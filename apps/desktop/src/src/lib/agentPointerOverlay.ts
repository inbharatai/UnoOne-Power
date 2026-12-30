/**
 * The visible computer-use cursor shown in the product UI. The native Windows
 * cursor is real input, but screenshots do not contain its sprite; this small
 * click-through always-on-top window gives the user the same blue-glow arrow
 * cue that the computer-use surface exposes while an action is being delivered.
 */
import { WebviewWindow } from '@tauri-apps/api/webviewWindow';
import { PhysicalPosition } from '@tauri-apps/api/dpi';
import { emit } from '@tauri-apps/api/event';

export const AGENT_POINTER_LABEL = 'agent-pointer-overlay';
export const AGENT_POINTER_SIZE = 76;

export interface AgentPointerEvent {
  x: number;
  y: number;
  cursor_x: number;
  cursor_y: number;
  action: string;
  title?: string | null;
  window_id?: number | null;
  at: string;
}

let overlay: WebviewWindow | null = null;
let creation: Promise<WebviewWindow | null> | null = null;
let hideTimer: number | null = null;
let previousPointer: { x: number; y: number } | null = null;

async function getOrCreateOverlay(): Promise<WebviewWindow | null> {
  if (overlay) return overlay;
  if (creation) return creation;
  creation = (async () => {
    try {
      const existing = await WebviewWindow.getByLabel(AGENT_POINTER_LABEL).catch(() => null);
      if (existing) {
        overlay = existing;
        return existing;
      }
      const created = new WebviewWindow(AGENT_POINTER_LABEL, {
        url: 'index.html#agent-pointer-overlay',
        width: AGENT_POINTER_SIZE,
        height: AGENT_POINTER_SIZE,
        decorations: false,
        transparent: true,
        alwaysOnTop: true,
        skipTaskbar: true,
        focus: false,
        visible: false,
        resizable: false,
        shadow: false,
      });
      const ready = await new Promise<boolean>(resolve => {
        created.once('tauri://created', () => resolve(true));
        created.once('tauri://error', () => resolve(false));
      });
      if (!ready) return null;
      overlay = created;
      await created.setIgnoreCursorEvents(true).catch(() => {});
      return created;
    } catch {
      return null;
    } finally {
      creation = null;
    }
  })();
  return creation;
}

/** Show the marker at physical screen coordinates and hide it after the act. */
export async function showAgentPointer(event: AgentPointerEvent): Promise<void> {
  const target = await getOrCreateOverlay();
  if (!target || !Number.isFinite(event.x) || !Number.isFinite(event.y)) return;
  const half = AGENT_POINTER_SIZE / 2;
  const previous = previousPointer;
  previousPointer = { x: event.x, y: event.y };
  await target
    .setPosition(new PhysicalPosition(Math.round(event.x - half), Math.round(event.y - half)))
    .catch(() => {});
  await target.show().catch(() => {});
  if (previous) {
    const trail = { dx: event.x - previous.x, dy: event.y - previous.y, action: event.action };
    window.setTimeout(() => { void emit('unoone:agent-pointer-trail', trail).catch(() => {}); }, 30);
  }
  if (hideTimer !== null) window.clearTimeout(hideTimer);
  // The glow persists long enough to be visible in a fast action sequence,
  // while never leaving a stale marker on the user's desktop after the run.
  hideTimer = window.setTimeout(() => {
    void target.hide().catch(() => {});
    hideTimer = null;
  }, event.action.includes('click') ? 900 : 1400);
}

export async function hideAgentPointer(): Promise<void> {
  if (hideTimer !== null) window.clearTimeout(hideTimer);
  hideTimer = null;
  await overlay?.hide().catch(() => {});
}
