/**
 * Integrated background assistant — shared frontend alert plumbing.
 *
 * The backend emits ONE alert event per item per alert window
 * (`assistant-alert`, broadcast to every webview) after its own gates:
 * quiet hours, hourly cap, one alert per item (no repeated alerts).
 * This module is the frontend side: subscribe to events and keep the
 * popup's non-sensitive UI preferences. Only the unlocked main app persists
 * transient alert/digest content so its popup can initialize; subscriber
 * webviews never persist message evidence.
 */
import { emit, listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { AssistantAlert, AssistantDigest } from './tauri';

const LAST_ALERT_KEY = 'unoone.assistantAlert.last';
const LAST_DIGEST_KEY = 'unoone.assistantDigest.last';
const POPUP_PREFS_KEY = 'unoone.assistantPopup';
export const ASSISTANT_VAULT_STATE_EVENT = 'unoone:assistant-vault-state';

export interface AssistantPopupPrefs {
  /** Frameless floating popup enabled (brief §3: with a disable option). */
  enabled: boolean;
  /** Always-on-top configurable (brief §3). */
  always_on_top: boolean;
  /** Remembered (clamped) position in physical pixels. */
  x: number | null;
  y: number | null;
}

const DEFAULT_PREFS: AssistantPopupPrefs = {
  enabled: true,
  always_on_top: true,
  x: null,
  y: null,
};

export function loadPopupPrefs(): AssistantPopupPrefs {
  try {
    const raw = window.localStorage.getItem(POPUP_PREFS_KEY);
    if (!raw) return { ...DEFAULT_PREFS };
    const parsed = JSON.parse(raw) as Partial<AssistantPopupPrefs>;
    return { ...DEFAULT_PREFS, ...parsed };
  } catch {
    return { ...DEFAULT_PREFS };
  }
}

export function savePopupPrefs(prefs: AssistantPopupPrefs): void {
  try {
    window.localStorage.setItem(POPUP_PREFS_KEY, JSON.stringify(prefs));
  } catch {
    /* no storage here — prefs fall back to defaults */
  }
}

/** Remember the most recent alert so a just-created popup can show it. */
export function storeLastAlert(alert: AssistantAlert): void {
  try {
    window.localStorage.setItem(LAST_ALERT_KEY, JSON.stringify({ alert, at: Date.now() }));
  } catch {
    /* noop */
  }
}

export function loadLastAlert(): AssistantAlert | null {
  try {
    const raw = window.localStorage.getItem(LAST_ALERT_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { alert: AssistantAlert; at: number };
    if (!parsed || !parsed.alert || typeof parsed.alert.id !== 'string') return null;
    return parsed.alert;
  } catch {
    return null;
  }
}

export function clearLastAlert(): void {
  try {
    window.localStorage.removeItem(LAST_ALERT_KEY);
  } catch {
    /* noop */
  }
}

/** The connector-digest plumbing mirrors the alert plumbing exactly: one
 * persisted newest digest (`unoone.assistantDigest.last`) + one subscribe.
 * The digest card is NOT an item alert: there is no Snooze/Done and the
 * item-retirement reaper never touches it (it only looks up item ids). */
export function storeLastDigest(digest: AssistantDigest): void {
  try {
    window.localStorage.setItem(LAST_DIGEST_KEY, JSON.stringify({ digest, at: Date.now() }));
  } catch {
    /* noop */
  }
}

export function loadLastDigest(): AssistantDigest | null {
  try {
    const raw = window.localStorage.getItem(LAST_DIGEST_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as { digest: AssistantDigest; at: number };
    if (!parsed || !parsed.digest || typeof parsed.digest.id !== 'string') return null;
    return parsed.digest;
  } catch {
    return null;
  }
}

export function clearLastDigest(): void {
  try {
    window.localStorage.removeItem(LAST_DIGEST_KEY);
  } catch {
    /* noop */
  }
}

/** Clear transient message content before locking and tell the separate
 * popup webview to erase its in-memory copy and hide. The encrypted Assistant
 * records remain in the vault and are available again after unlock. */
export function setAssistantVaultLocked(locked: boolean): void {
  if (locked) {
    clearLastAlert();
    clearLastDigest();
  }
  void emit(ASSISTANT_VAULT_STATE_EVENT, { locked }).catch(() => {
    // The popup may not exist. Local transient storage is still cleared.
  });
}

/** Subscribe to backend connector digests (same event discipline as the
 * alerts: the backend enforced quiet hours + the hourly cap). */
export function subscribeAssistantDigest(
  handler: (digest: AssistantDigest) => void,
): Promise<UnlistenFn> {
  return listen<AssistantDigest>('assistant-digest', event => {
    const payload = event.payload as AssistantDigest | undefined;
    if (!payload || typeof payload.id !== 'string') return;
    handler(payload);
  });
}

/**
 * Subscribe to backend alerts. Backend already enforces quiet hours, the
 * hourly cap and the one-alert-per-item rule; the handler just reacts.
 */
export function subscribeAssistantAlerts(
  handler: (alert: AssistantAlert) => void,
): Promise<UnlistenFn> {
  return listen<AssistantAlert>('assistant-alert', event => {
    const payload = event.payload as AssistantAlert | undefined;
    if (!payload || typeof payload.id !== 'string') return;
    handler(payload);
  });
}
