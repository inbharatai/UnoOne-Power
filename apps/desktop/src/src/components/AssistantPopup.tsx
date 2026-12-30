/**
 * Assistant alert popup (brief §3) — the content of the frameless floating
 * window mounted at `index.html#assistant-popup`. Draggable header; actions
 * Open / Snooze / Done; never steals focus; quiet hours and the
 * one-alert-per-item rule are enforced by the backend.
 */
import React, { useEffect, useMemo, useState } from 'react';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { listen } from '@tauri-apps/api/event';
import { LogicalSize } from '@tauri-apps/api/dpi';
import { tauriApi, type AssistantAlert, type AssistantCounts, type AssistantDigest } from '../lib/tauri';
import {
  clearLastAlert,
  clearLastDigest,
  loadLastAlert,
  loadLastDigest,
  loadPopupPrefs,
  ASSISTANT_VAULT_STATE_EVENT,
  savePopupPrefs,
  subscribeAssistantAlerts,
  subscribeAssistantDigest,
} from '../lib/assistantAlerts';
import {
  ASSISTANT_POPUP_W,
  ASSISTANT_POPUP_H,
  rememberPopupPosition,
  focusMainAndShowAssistant,
} from '../lib/assistantPopup';

const CATEGORY_LABEL: Record<string, string> = {
  important: "Today's important item",
  call: 'Call to make',
  reply: 'Reply / follow-up',
  deadline: 'Deadline',
};

/** Heading shown when the card is a connector digest (2026-10-23) — mail /
 * WhatsApp heads-up, not an item alert. */
const DIGEST_LABEL = 'New updates';

const SNOOZE_CHOICES = [
  { minutes: 5, label: '5 min' },
  { minutes: 30, label: '30 min' },
  { minutes: 60, label: '1 hour' },
  { minutes: 24 * 60, label: 'Tomorrow' },
];

/** Collapsed size when the person minimizes the popup to its title bar
 * (I2, 2026-10-15) — the item keeps floating above the work without eating
 * the corner; any new alert re-expands it automatically. */
const MINIMIZED_W = 280;
const MINIMIZED_H = 44;

/** Expanded height with the companion strip's quick ask open (P4, 2026-11-13):
 * the base card + the ask input/answer need one extra band. */
const ASK_H = 368;

function fmtDue(due: string | null): string {
  if (!due) return '';
  try {
    return new Date(due).toLocaleString([], {
      month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
    });
  } catch {
    return due;
  }
}

export function AssistantPopup() {
  const [current, setCurrent] = useState<AssistantAlert | null>(() => loadLastAlert());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [snoozeOpen, setSnoozeOpen] = useState(false);
  const unlistenRef = React.useRef<(() => void) | null>(null);
  const digestUnlistenRef = React.useRef<(() => void) | null>(null);
  const draftUnlistenRef = React.useRef<(() => void) | null>(null);
  const [minimized, setMinimized] = useState(false);
  const minimizedRef = React.useRef(false);
  const currentRef = React.useRef<AssistantAlert | null>(current);
  const vaultLockedRef = React.useRef(false);
  // Companion strip (P4, 2026-11-13): today's review badge, the latest
  // digest, and a quick ask — riding the SAME gated read-only chat lane the
  // main assistant uses. Nothing about the quick ask executes; it asks.
  const [reviewCount, setReviewCount] = useState<number | null>(null);
  const [askOpen, setAskOpen] = useState(false);
  const [askText, setAskText] = useState('');
  const [askBusy, setAskBusy] = useState(false);
  const [askReply, setAskReply] = useState('');
  const [askError, setAskError] = useState('');
  // P4 draft hotkey chip: the press lands in the BACKEND (Ctrl+Alt+D) and
  // this card reports the honest outcome — the draft in the clipboard, or
  // exactly why not. It never reports a send.
  interface DraftReadyEvent { chars?: number; model_id?: string | null; note?: string; error?: string; hotkey?: string }
  const [draftNote, setDraftNote] = useState<string | null>(null);
  const [draftIsError, setDraftIsError] = useState(false);
  const loadReviewCount = React.useCallback(async (disposedCheck: () => boolean) => {
    try {
      const items = await tauriApi.assistantListItems();
      if (disposedCheck()) return;
      // Locked-vault throws are caught below — the badge then stays absent
      // honestly instead of reading a fake zero.
      setReviewCount(items.tasks.filter(t => t.state === 'task' || t.state === 'snoozed').length);
    } catch {
      if (!disposedCheck()) setReviewCount(null);
    }
  }, []);
  useEffect(() => {
    void loadReviewCount(() => vaultLockedRef.current);
  }, [loadReviewCount]);

  // The draft hotkey's honest outcome chip (raised by the backend once the
  // draft is in the clipboard — or when it could not be).
  useEffect(() => {
    let disposed = false;
    listen<DraftReadyEvent>('unoone-draft-ready', event => {
      if (disposed || vaultLockedRef.current) return;
      if (event.payload.error) {
        setDraftIsError(true);
        setDraftNote(`${event.payload.hotkey ?? 'Draft hotkey'}: ${event.payload.error}`);
      } else {
        setDraftIsError(false);
        setDraftNote(event.payload.note ?? 'Draft copied to your clipboard — review and paste it. Nothing was sent.');
      }
    })
      .then(fn => { if (disposed) fn(); else draftUnlistenRef.current = fn; })
      .catch(() => { /* feed missing; the chip stays absent honestly */ });
    return () => { disposed = true; };
  }, []);
  // Connector digest (2026-10-23): a SEPARATE card mode — never an item
  // alert, so the `assistant-items-changed` retirement reaper never
  // touches it (it looks up item ids; a digest id is not an item id).
  const [digest, setDigest] = useState<AssistantDigest | null>(() => loadLastDigest());
  const digestRef = React.useRef<AssistantDigest | null>(digest);
  /** Whichever feed arrived (or existed) last — the card follows it. */
  const [mode, setMode] = useState<'alert' | 'digest'>(current ? 'alert' : 'digest');

  useEffect(() => {
    let disposed = false;
    const win = getCurrentWindow();

    const vaultState = listen<{ locked: boolean }>(ASSISTANT_VAULT_STATE_EVENT, event => {
      const locked = event.payload?.locked === true;
      vaultLockedRef.current = locked;
      if (!locked) return;
      clearLastAlert();
      clearLastDigest();
      currentRef.current = null;
      digestRef.current = null;
      setCurrent(null);
      setDigest(null);
      setReviewCount(null);
      setBusy(false);
      setAskBusy(false);
      setAskOpen(false);
      setAskText('');
      setAskReply('');
      setAskError('');
      setError('');
      setDraftNote(null);
      minimizedRef.current = false;
      setMinimized(false);
      setSnoozeOpen(false);
      void win.hide().catch(() => {});
    }).then(fn => {
      if (disposed) fn();
      return fn;
    }).catch(() => () => {});

    subscribeAssistantAlerts(alert => {
      if (disposed || vaultLockedRef.current) return;
      setError('');
      setSnoozeOpen(false);
      // A new alert re-expands a minimized popup (I2) — nothing important
      // should shrink into the corner unnoticed.
      if (minimizedRef.current) {
        minimizedRef.current = false;
        setMinimized(false);
        void win.setSize(new LogicalSize(ASSISTANT_POPUP_W, ASSISTANT_POPUP_H)).catch(() => {});
      }
      currentRef.current = alert;
      setCurrent(alert);
      setMode('alert');
    })
      .then(fn => {
        if (disposed) fn();
        else unlistenRef.current = fn;
      })
      .catch(() => { /* feed missing; the stored alert still shows */ });

    subscribeAssistantDigest(newDigest => {
      if (disposed || vaultLockedRef.current) return;
      setError('');
      setSnoozeOpen(false);
      if (minimizedRef.current) {
        minimizedRef.current = false;
        setMinimized(false);
        void win.setSize(new LogicalSize(ASSISTANT_POPUP_W, ASSISTANT_POPUP_H)).catch(() => {});
      }
      digestRef.current = newDigest;
      setDigest(newDigest);
      setMode('digest');
    })
      .then(fn => {
        if (disposed) fn();
        else digestUnlistenRef.current = fn;
      })
      .catch(() => { /* feed missing; the stored digest still shows */ });

    // Retirement (I5, 2026-10-15): when the item behind the alert is
    // resolved elsewhere (panel Done/Cancel, chat Undo, another popup), the
    // alert must not outlive it — resolve review-defect 6 "stale alert".
    const retirement = listen<AssistantCounts>('assistant-items-changed', () => {
      void (async () => {
        // The badge is the same truth the main panel acts on — re-read on
        // every item change so it can never drift from the panel.
        void loadReviewCount(() => disposed || vaultLockedRef.current);
        const active = currentRef.current;
        if (!active) return;
        const items = await tauriApi.assistantListItems().catch(() => null);
        if (!items || disposed || vaultLockedRef.current) return;
        const still = items.tasks.find(task => task.id === active.id);
        if (!still || still.state !== 'task') {
          clearLastAlert();
          currentRef.current = null;
          setCurrent(null);
        }
      })();
    }).then(fn => {
      if (disposed) fn();
      return fn;
    }).catch(() => { /* feed missing; popup stays as-is */ return () => {}; });

    // Persist the dragged position, clamped to the visible work area.
    const moved = listen('tauri://moved', () => {
      void (async () => {
        const pos = await win.outerPosition().catch(() => null);
        if (pos && !disposed) void rememberPopupPosition(pos.x, pos.y);
      })();
    }).then(fn => {
      if (disposed) fn();
      return fn;
    });

    // Keep always-on-top in sync with the panel toggle.
    win.setAlwaysOnTop(loadPopupPrefs().always_on_top).catch(() => {});

    return () => {
      disposed = true;
      unlistenRef.current?.();
      digestUnlistenRef.current?.();
      draftUnlistenRef.current?.();
      void retirement.then(fn => fn());
      void moved.then(fn => fn());
      void vaultState.then(fn => fn());
    };
  }, [loadReviewCount]);

  const showDigest = digest !== null && mode === 'digest';
  const title = current?.title ?? '';
  const category = current ? CATEGORY_LABEL[current.category] ?? current.category : '';
  const due = useMemo(() => fmtDue(current?.due ?? null), [current?.due]);
  const snippet = current?.evidence_snippet ?? '';

  const closeWindow = () => {
    void getCurrentWindow().hide().catch(() => {});
    setCurrent(null);
    setSnoozeOpen(false);
  };

  /** Collapse to the draggable title bar (I2). A new alert re-expands; the
   * + button restores manually. */
  const minimizeNow = () => {
    minimizedRef.current = true;
    setSnoozeOpen(false);
    setMinimized(true);
    void getCurrentWindow().setSize(new LogicalSize(MINIMIZED_W, MINIMIZED_H)).catch(() => {});
  };

  const restoreNow = () => {
    minimizedRef.current = false;
    setMinimized(false);
    void getCurrentWindow().setSize(new LogicalSize(ASSISTANT_POPUP_W, ASSISTANT_POPUP_H)).catch(() => {});
  };

  const finish = () => {
    clearLastAlert();
    closeWindow();
  };

  const onDone = async () => {
    if (!current || vaultLockedRef.current) return;
    setBusy(true);
    setError('');
    try {
      await tauriApi.assistantItemComplete(current.id);
      finish();
    } catch (e) {
      if (!vaultLockedRef.current) setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (!vaultLockedRef.current) setBusy(false);
    }
  };

  const onSnooze = async (minutes: number) => {
    if (!current || vaultLockedRef.current) return;
    setBusy(true);
    setError('');
    try {
      await tauriApi.assistantItemSnooze(current.id, minutes);
      finish();
    } catch (e) {
      if (!vaultLockedRef.current) setError(e instanceof Error ? e.message : String(e));
    } finally {
      if (!vaultLockedRef.current) setBusy(false);
    }
  };

  const onOpen = async () => {
    if (vaultLockedRef.current) return;
    await focusMainAndShowAssistant();
    closeWindow();
  };

  const setAlwaysOnTopNow = async (on: boolean) => {
    savePopupPrefs({ ...loadPopupPrefs(), always_on_top: on });
    await getCurrentWindow().setAlwaysOnTop(on).catch(() => {});
  };

  // ------- companion strip: quick ask (P4, 2026-11-13) — draft-free ask lane
  const growForAsk = (on: boolean) => {
    void getCurrentWindow()
      .setSize(new LogicalSize(ASSISTANT_POPUP_W, on ? ASK_H : ASSISTANT_POPUP_H))
      .catch(() => { /* the ask still works inside the base band if it can't grow */ });
  };
  const resetAsk = () => {
    setAskOpen(false);
    setAskText('');
    setAskReply('');
    setAskError('');
    growForAsk(false);
  };
  const submitAsk = async (e?: React.FormEvent) => {
    e?.preventDefault();
    const question = askText.trim();
    if (!question || askBusy || vaultLockedRef.current) return;
    setAskBusy(true);
    setAskError('');
    try {
      // Quick ask rides the SAME unified Harness lane, read-only (no full
      // access): it asks — it never executes. The conversation id is real
      // (the run's turns land in the vault like any chat turn); "Open" hands
      // the main assistant the floor to continue it.
      const harness = await tauriApi.harnessChat(
        question, [], `conv-quick-${Date.now()}`, false,
      );
      if (vaultLockedRef.current) return;
      // Clip by code points (Array.from), never raw bytes — the same
      // multi-byte-safe rule the backend's clip enforces.
      setAskReply(Array.from(harness.output).slice(0, 400).join(''));
    } catch (err) {
      if (!vaultLockedRef.current) setAskError(err instanceof Error ? err.message : String(err));
    } finally {
      setAskBusy(false);
    }
  };

  return (
    <div className="ap-popup" data-testid="assistant-popup">
      <div
        className="ap-popup-head"
        data-testid="assistant-popup-drag"
        onPointerDown={e => {
          if (e.button !== 0) return;
          void getCurrentWindow().startDragging().catch(() => {});
        }}
      >
        <span className="ap-dot" />
        <span className="ap-title">{showDigest ? DIGEST_LABEL : current ? category : 'Assistant'}</span>
        {reviewCount !== null && !minimized && (
          <span className="ap-badge" data-testid="assistant-review-badge" title="Items waiting for your review in the Assistant panel">
            {reviewCount} review{reviewCount === 1 ? '' : 's'}
          </span>
        )}
        <button
          className="ap-close"
          data-testid="assistant-popup-minimize"
          aria-label={minimized ? 'Restore the alert popup' : 'Minimize the alert to its title bar'}
          title={minimized ? 'Restore' : 'Minimize to title bar'}
          onClick={() => void (minimized ? restoreNow() : minimizeNow())}
        >
          {minimized ? '+' : '–'}
        </button>
        <button
          className="ap-close"
          aria-label="Hide the alert"
          title="Hide (the item stays in your Assistant panel)"
          onClick={closeWindow}
        >
          ×
        </button>
      </div>
      {!minimized && ((showDigest ? (
        <div className="ap-popup-body" data-testid="assistant-digest-card">
          {digest!.mail_count > 0 && (
            <div className="ap-digest-group" data-testid="assistant-digest-mail">
              <div className="ap-digest-heading">Mail — {digest!.mail_count} new</div>
              {digest!.mail_lines.map((line, i) => (
                <div className="ap-digest-line" key={`m${i}`} title={line}>
                  {line}
                </div>
              ))}
            </div>
          )}
          {digest!.wa_count > 0 && (
            <div className="ap-digest-group" data-testid="assistant-digest-wa">
              <div className="ap-digest-heading">WhatsApp — {digest!.wa_count} new</div>
              {digest!.wa_lines.map((line, i) => (
                <div className="ap-digest-line" key={`w${i}`} title={line}>
                  {line}
                </div>
              ))}
            </div>
          )}
          {error && <div className="ap-error" role="alert">{error}</div>}
          <div className="ap-actions">
            <button className="btn btn-primary btn-sm" onClick={() => void onOpen()} disabled={busy}>
              Open
            </button>
            <button
              className="btn btn-secondary btn-sm"
              data-testid="assistant-digest-hide"
              onClick={() => {
                clearLastDigest();
                digestRef.current = null;
                setDigest(null);
                closeWindow();
              }}
              disabled={busy}
            >
              Hide
            </button>
          </div>
        </div>
      ) : current ? (
        <div className="ap-popup-body">
          <div className="ap-item-title" data-testid="assistant-popup-title" title={title}>
            {title}
          </div>
          {due && <div className="ap-due" data-testid="assistant-popup-due">{due}</div>}
          {snippet && <div className="ap-snippet" title={snippet}>{snippet}</div>}
          {error && <div className="ap-error" role="alert">{error}</div>}
          <div className="ap-actions">
            <button className="btn btn-primary btn-sm" onClick={() => void onOpen()} disabled={busy}>
              Open
            </button>
            <div className="ap-snooze-wrap">
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => setSnoozeOpen(open => !open)}
                disabled={busy}
                aria-expanded={snoozeOpen}
              >
                Snooze
              </button>
              {snoozeOpen && (
                <div className="ap-snooze-menu" role="menu" data-testid="assistant-popup-snooze-menu">
                  {SNOOZE_CHOICES.map(choice => (
                    <button
                      key={choice.minutes}
                      role="menuitem"
                      className="ap-snooze-choice"
                      onClick={() => void onSnooze(choice.minutes)}
                    >
                      {choice.label}
                    </button>
                  ))}
                </div>
              )}
            </div>
            <button className="btn btn-secondary btn-sm" onClick={() => void onDone()} disabled={busy}>
              Done
            </button>
          </div>
        </div>
      ) : (
        <div className="ap-popup-body">
          <div className="ap-empty">No active alert.</div>
          <label className="ap-toggle">
            <input
              type="checkbox"
              checked={loadPopupPrefs().always_on_top}
              onChange={e => void setAlwaysOnTopNow(e.target.checked)}
            />
            Keep this window on top
          </label>
        </div>
      ))
      )}
      {/* Companion strip quick ask (P4, 2026-11-13): one gated ask lane,
       * never an action lane. */}
      {!minimized && (
        <div className="ap-ask" data-testid="assistant-quick-ask">
          {askOpen ? (askReply ? (
            <div data-testid="assistant-quick-ask-reply">
              <div className="ap-snippet" title={askReply}>{askReply}</div>
              <div className="ap-actions">
                <button className="btn btn-primary btn-sm" onClick={() => void onOpen()}>
                  Open in assistant
                </button>
                <button
                  className="btn btn-secondary btn-sm"
                  data-testid="assistant-quick-ask-again"
                  onClick={() => { setAskReply(''); setAskText(''); }}
                >
                  Ask again
                </button>
              </div>
            </div>
          ) : (
            <form onSubmit={submitAsk}>
              <input
                className="ap-ask-input"
                data-testid="assistant-quick-ask-input"
                aria-label="Quick ask"
                placeholder="Quick ask — answered locally from your knowledge"
                value={askText}
                onChange={e => setAskText(e.target.value)}
                disabled={askBusy}
              />
              <div className="ap-actions">
                <button
                  className="btn btn-primary btn-sm"
                  type="submit"
                  data-testid="assistant-quick-ask-send"
                  disabled={askBusy || !askText.trim()}
                >
                  {askBusy ? 'Asking…' : 'Ask'}
                </button>
                <button
                  className="btn btn-secondary btn-sm"
                  type="button"
                  onClick={resetAsk}
                  disabled={askBusy}
                >
                  Close
                </button>
              </div>
              {askError && <div className="ap-error" role="alert">{askError}</div>}
            </form>
          )) : (
            <button
              className="btn btn-secondary btn-sm"
              data-testid="assistant-quick-ask-open"
              onClick={() => { setAskOpen(true); growForAsk(true); }}
            >
              Quick ask
            </button>
          )}
        </div>
      )}
      {/* P4 draft chip: the outcome of the last Ctrl+Alt+D press, raised by
       * the backend. It survives minimize — the press may happen at any
       * moment while the card is collapsed, and the honest outcome must not
       * be lost. Draft-only: it repeats that nothing was sent. */}
      {draftNote && (
        <div
          className={draftIsError ? 'ap-error' : 'ap-snippet'}
          data-testid="assistant-draft-chip"
          role={draftIsError ? 'alert' : undefined}
          title={draftNote}
        >
          {draftNote}
        </div>
      )}
    </div>
  );
}
