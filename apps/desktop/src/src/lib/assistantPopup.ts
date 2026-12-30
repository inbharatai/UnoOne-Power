/**
 * The assistant's true floating alert popup (brief §3): a frameless,
 * always-on-top-capable, non-focus-stealing window the FRONTEND creates —
 * a window created from Rust never started its WebView2 content
 * (live-caught defect #40), so this exact proven JS path is used.
 */
import { WebviewWindow } from '@tauri-apps/api/webviewWindow';
import { emit } from '@tauri-apps/api/event';
import { PhysicalPosition } from '@tauri-apps/api/dpi';
import { currentMonitor } from '@tauri-apps/api/window';
import { tauriApi } from './tauri';
import { loadPopupPrefs, savePopupPrefs, type AssistantPopupPrefs } from './assistantAlerts';

export const ASSISTANT_POPUP_LABEL = 'assistant-popup';
export const ASSISTANT_POPUP_W = 360;
/** 196 → 232 with the 2026-10-23 connector digest: the card may carry two
 * group headings + up to 6 clipped lines and must not clip them. */
export const ASSISTANT_POPUP_H = 232;

const clamp = (value: number, min: number, max: number) =>
  Math.min(Math.max(value, min), max);

/** Clamp a remembered position into the current monitor's work area. */
export async function clampPosition(
  prefs: AssistantPopupPrefs,
): Promise<{ x: number; y: number } | null> {
  if (prefs.x === null || prefs.y === null) return null;
  const monitor = await currentMonitor().catch(() => null);
  if (!monitor) return null;
  const mx = monitor.position.x;
  const my = monitor.position.y;
  const w = monitor.size.width;
  const h = monitor.size.height;
  return {
    x: clamp(prefs.x, mx + 8, mx + w - ASSISTANT_POPUP_W - 8),
    y: clamp(prefs.y, my + 8, my + h - ASSISTANT_POPUP_H - 8),
  };
}

/**
 * Create (or reveal) the popup. Resolves false when refused — callers then
 * stay silent (the badge + panel still carry the item; no fake toast).
 *
 * 2026-10-15 live defect (workstream G): eight alerts can land inside one
 * sweep, each inside this function's label check → the in-flight creation is
 * invisible to `getByLabel`, and all eight constructed — leaving eight
 * always-on-top popup windows stacking in the corner. Every concurrent
 * caller now shares ONE in-flight promise; later callers re-check the label
 * after it settles.
 */
let popupCreationInFlight: Promise<boolean> | null = null;

/**
 * Ensure the floating assistant popup exists; return false when it could
 * NOT be created (defect-#40 territory: the JS path is proven, but a webview
 * creation error is still possible). When the caller passes alert content,
 * a genuine native Windows toast is raised as the LAST-RESORT path — the
 * same honest title-class content, backend-redacted (assistant_toast), so a
 * failed creation never turns into silence.
 */
export async function ensureAssistantPopup(
  alertTitle?: string,
): Promise<boolean> {
  if (popupCreationInFlight) return popupCreationInFlight;
  popupCreationInFlight = createOrRevealPopup().then(created => {
    if (!created && alertTitle) {
      void tauriApi
        // Native notifications can remain visible after the app locks. Keep
        // this fallback generic; message subjects/snippets stay inside the
        // popup and unlocked Assistant panel.
        .assistantToast('UnoOne Assistant', 'A new item is available in the Assistant panel.')
        .catch(() => {
          /* no popup AND no toast — the item stays in the panel only */
        });
    }
    return created;
  }).finally(() => { popupCreationInFlight = null; });
  return popupCreationInFlight;
}

async function createOrRevealPopup(): Promise<boolean> {
  try {
    const existing = await WebviewWindow.getByLabel(ASSISTANT_POPUP_LABEL).catch(() => null);
    const prefs = loadPopupPrefs();
    if (existing) {
      await existing.setAlwaysOnTop(prefs.always_on_top).catch(() => {});
      await existing.show().catch(() => {});
      return true;
    }
    const webview = new WebviewWindow(ASSISTANT_POPUP_LABEL, {
      url: 'index.html#assistant-popup',
      width: ASSISTANT_POPUP_W,
      height: ASSISTANT_POPUP_H,
      decorations: false,
      alwaysOnTop: prefs.always_on_top,
      skipTaskbar: true,
      focus: false, // never steal focus while the user types (brief §3)
      visible: false, // shown after it is positioned
      resizable: false,
    });
    return await new Promise<boolean>(resolve => {
      webview.once('tauri://error', () => resolve(false));
      webview.once('tauri://created', () => {
        void (async () => {
          const pos = await clampPosition(prefs).catch(() => null);
          if (pos) {
            await webview
              .setPosition(new PhysicalPosition(pos.x, pos.y))
              .catch(() => {});
          }
          await webview.show().catch(() => {});
          resolve(true);
        })();
      });
    });
  } catch {
    return false;
  }
}

/** Persist the popup position after a drag (clamped). Called by the popup. */
export async function rememberPopupPosition(x: number, y: number): Promise<void> {
  const prefs = loadPopupPrefs();
  const clamped = await clampPosition({ ...prefs, x, y }).catch(() => null);
  savePopupPrefs({ ...prefs, x: clamped ? clamped.x : x, y: clamped ? clamped.y : y });
}

export async function focusMainAndShowAssistant(): Promise<void> {
  // Cross-window request: the main App listens for this event, switches to
  // the Assistant panel and brings itself forward.
  await emit('unoone:show-assistant', {}).catch(() => {});
}

/** Hide the existing popup (used when the popup preference is turned off). */
export async function hideAssistantPopup(): Promise<void> {
  try {
    const existing = await WebviewWindow.getByLabel(ASSISTANT_POPUP_LABEL).catch(() => null);
    if (existing) await existing.hide().catch(() => {});
  } catch {
    /* noop */
  }
}
