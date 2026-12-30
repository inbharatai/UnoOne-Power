import { invoke } from '@tauri-apps/api/core';
import { tauriApi } from './tauri';
import { WebviewWindow } from '@tauri-apps/api/webviewWindow';

export const BROWSER_WORKSPACE_LABEL = 'browser-workspace';

/** Restore and enlarge an existing workspace before asking the user to use it.
 * Showing first restores minimized windows; maximize is intentionally best
 * effort so unsupported window managers retain their current size. */
export async function revealBrowserWorkspaceWindow(
  window: Pick<WebviewWindow, 'show' | 'maximize' | 'setFocus'>,
  focus = true,
): Promise<void> {
  await window.show();
  await window.maximize().catch(() => {});
  if (focus) await window.setFocus().catch(() => {});
}

// White-window guard (2026-10-31): the born page MUST stay `about:blank` and
// the never-white state comes from the backend status-card painter instead.
// A live round tried birthing the window on a `data:text/html` status card —
// the created window answered evals but Chrome-class engines BLOCK top-level
// navigation initiated from a data: document, so browser.act could never
// leave the card page (owner-visible: every weather/news fetch failed until
// reverted). The backend paints the card exactly once the window verifiably
// answers evals (browser.rs `ensure_session`), which covers both this path
// and the UI path without touching the proven construction.

// Unknown ownership must not open a second surface.
export async function hasDetachedBrowser(): Promise<boolean | undefined> {
  try { return !!(await WebviewWindow.getByLabel(BROWSER_WORKSPACE_LABEL)); }
  catch { return undefined; }
}

/** Close a detached browser window and return its current URL so the dock can
 *  reopen the same page inside the panel. Never stops a dock-bound session. */
export async function closeDetachedBrowser(): Promise<string | null> {
  let url: string | null = null;
  try {
    const status = await tauriApi.browserSessionStatus();
    if (status.active && status.window_label === BROWSER_WORKSPACE_LABEL) {
      url = status.current_url;
      await tauriApi.stopBrowserSession().catch(() => null);
    }
  } catch { /* ignore */ }
  try {
    const existing = await WebviewWindow.getByLabel(BROWSER_WORKSPACE_LABEL).catch(() => null);
    if (existing) await existing.close().catch(() => {});
  } catch { /* ignore */ }
  for (let i = 0; i < 30; i++) {
    const still = await WebviewWindow.getByLabel(BROWSER_WORKSPACE_LABEL).catch(() => null);
    if (!still) break;
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  return url;
}

type DockController = {
  open: (focus: boolean) => Promise<boolean>;
  close: () => Promise<boolean>;
};
let dock: DockController | undefined;
export function registerBrowserDock(controller: DockController) {
  dock = controller;
  return () => { if (dock === controller) dock = undefined; };
}
export function closeBrowserDock() {
  return dock?.close() ?? Promise.resolve(false);
}

/** Both the agent event and direct UI requests use the mounted dock first. */
export async function ensureBrowserWorkspaceWindow(focus = true): Promise<boolean> {
  return dock ? dock.open(focus) : openDetachedBrowser(focus);
}

// Only the detached path binds the legacy label. Placement owns binding for
// the native child; rebinding it here would silently redirect browser actions.
export async function openDetachedBrowser(focus = true, current = () => true): Promise<boolean> {
  if (!await createDetachedWindow(focus, current) || !current()) return false;
  try {
    const status = await tauriApi.browserSessionStatus();
    if (!current()) return false;
    if (status.active && status.window_label === BROWSER_WORKSPACE_LABEL) return true;
    return (await tauriApi.startBrowserSession(BROWSER_WORKSPACE_LABEL)).success;
  } catch { return false; }
}

/** Create (or focus) the browser-workspace window. Resolves false on error.
 *  The same proven JS WebviewWindow path; one lookup-then-create flow, so
 *  parallel requests cannot double-spawn (they race on the same label, and
 *  a second creation of an existing Tauri window label fails cleanly).
 *  `focus` defaults to the UI path (true): the user clicked open. The
 *  agent-lane path passes false — a background browser.act opening must not
 *  steal the typing focus mid-chat (owner-caught 2026-10-31). */
async function createDetachedWindow(focus: boolean, current: () => boolean): Promise<boolean> {
  try {
    const existing = await WebviewWindow.getByLabel(BROWSER_WORKSPACE_LABEL).catch(() => null);
    if (!current()) return false;
    if (existing) {
      // Agent-created browser work must be visible and large enough for a
      // human to follow. `show()` does not request keyboard focus, so the
      // background lane can recover a minimized window without stealing the
      // chat input; the explicit focus call remains limited to the UI path.
      await revealBrowserWorkspaceWindow(existing, focus);
      return current() && await invoke<boolean>('browser_dock',{action:'restore_detached'}) && current();
    }
    const w = new WebviewWindow(BROWSER_WORKSPACE_LABEL, {
      url: 'about:blank',
      focus,
      width: 1180,
      height: 820,
      title: 'Browser Workspace',
      resizable: true,
    });
    const created = await new Promise<boolean>(resolve => {
      w.once('tauri://error', () => resolve(false));
      w.once('tauri://created', () => resolve(true));
    });
    if (created && !current()) {
      await w.close();
      return false;
    }
    if (created) {
      // Prefer a maximized workspace for news, web apps, and canvas games.
      // The fixed size above is only the pre-maximize fallback for window
      // managers that refuse maximize during creation.
      await revealBrowserWorkspaceWindow(w, focus);
    }
    return created;
  } catch {
    return false;
  }
}
