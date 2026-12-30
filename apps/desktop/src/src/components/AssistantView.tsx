import { AssistantBriefing } from './AssistantBriefing';
import { LocalConnections } from './LocalConnections';
import { labControls } from '../lib/experimental';
/**
 * Assistant panel (brief §2) — the single sidebar entry for everything the
 * integrated background assistant does: Today's important items, Calls to
 * make, Replies & follow-ups, Upcoming calendar events & deadlines,
 * connected accounts, and the background assistant status — each row
 * evidence-grounded (who/why/supporting words, brief §6), nothing invented.
 */
import React, { useCallback, useEffect, useRef, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import {
  tauriApi,
  type AssistantItems,
  type AssistantReviewCard,
  type AssistantStatus,
  type AssistantTask,
  type OutcomeEntry,
  type OwnerProfileFact,
  type OwnerStyleSnapshot,
  type PlanCard,
  type PlanWorkspace,
  type WaStatus,
  type WebConnection,
} from '../lib/tauri';
import {
  loadPopupPrefs,
  savePopupPrefs,
  type AssistantPopupPrefs,
} from '../lib/assistantAlerts';
import { ASSISTANT_POPUP_LABEL, ensureAssistantPopup, hideAssistantPopup } from '../lib/assistantPopup';
import { WebviewWindow as ConcreteWebviewWindow } from '@tauri-apps/api/webviewWindow';

type ChipTone = 'ok' | 'warn' | 'bad' | 'neutral';

function Chip({ tone, children, testId }: { tone: ChipTone; children: React.ReactNode; testId?: string }) {
  return (
    <span className={`ct-chip ct-tone-${tone}`} data-testid={testId}>
      {children}
    </span>
  );
}

const CATEGORY_LABEL: Record<string, string> = {
  important: "Today's important items",
  call: 'Calls to make',
  reply: 'Replies & follow-ups',
  deadline: 'Upcoming calendar events & deadlines',
};

const REVIEW_SECTION_LABEL: Record<string, string> = {
  email: 'Email',
  calendar: 'Calendar',
  whatsapp: 'WhatsApp',
  parked: 'Parked goals',
  reminder: 'Manual reminder',
};

const DUE_KIND_LABEL: Record<string, string> = {
  synced: 'from calendar',
  local_reminder: 'your reminder',
  proposed: 'suggested by AI',
};

/** P3: one harness step in the approved plan run's live feed. */
interface PlanProgressEvent {
  phase: 'call' | 'result';
  tool: string;
  detail: string;
  at: string;
  run_id?: string;
}

/** WhatsApp watcher status → honest chip copy (read-only; no send path). */
function waChip(status: WaStatus | null): { tone: ChipTone; text: string } | null {
  if (!status) return null;
  switch (status.state) {
    case 'linked': {
      const lastInbound = status.last_inbound_at
        ? new Date(status.last_inbound_at)
        : null;
      const activity = lastInbound && Number.isFinite(lastInbound.getTime())
        ? `last inbound ${lastInbound.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}`
        : 'waiting for new messages';
      return { tone: 'ok', text: `WhatsApp active · ${activity}` };
    }
    case 'qr':
    case 'connecting':
    case 'connecting-restore':
      if (status.error_note) {
        return { tone: 'bad', text: `WhatsApp connection issue — ${status.error_note}` };
      }
      return { tone: 'warn', text: 'WhatsApp connecting…' };
    case 'error':
      return { tone: 'bad', text: `WhatsApp error${status.error_note ? ` — ${status.error_note}` : ''}` };
    case 'logged_out':
      return { tone: 'warn', text: 'WhatsApp logged out' };
    case 'offline':
      if (!status.session_saved) return null;
      if (status.error_note) {
        return { tone: 'bad', text: `WhatsApp watcher offline — ${status.error_note}` };
      }
      if (!status.node_available) {
        return { tone: 'bad', text: 'WhatsApp paired, but its Node runtime is unavailable' };
      }
      return { tone: 'warn', text: 'WhatsApp paired; watcher offline while automatic restore is pending' };
    default:
      return null;
  }
}

/** Website connection status → honest chip copy (evidence levels differ). */
function webChip(conn: WebConnection): { tone: ChipTone; text: string } {
  switch (conn.status) {
    case 'connected':
      return conn.evidence === 'verified'
        ? { tone: 'ok', text: 'Connected (verified)' }
        : { tone: 'ok', text: 'Connected (you confirmed)' };
    case 'needs_verification':
      return { tone: 'warn', text: 'Needs your confirmation' };
    case 'waiting_for_login':
      return { tone: 'warn', text: 'Waiting for your sign-in' };
    case 'reconnect_required':
      return { tone: 'bad', text: 'Signed out — reconnect' };
    case 'opening':
      return { tone: 'neutral', text: 'Opening…' };
    case 'error':
      return { tone: 'bad', text: 'Error' };
    default:
      return { tone: 'neutral', text: conn.status };
  }
}

function fmtDue(due: string | null, snooze: string | null): string {
  const value = snooze ?? due;
  if (!value) return '';
  try {
    return new Date(value).toLocaleString([], {
      month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit',
    });
  } catch {
    return value;
  }
}

/** Human "N min ago" for the heartbeat chip (I6). */
function fmtAgo(iso: string | null, nowMs: number): string {
  if (!iso) return 'not yet';
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return 'not yet';
  const mins = Math.max(0, Math.round((nowMs - t) / 60_000));
  if (mins < 1) return 'just now';
  if (mins < 60) return `${mins} min ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours} hr ago`;
  return `${Math.floor(hours / 24)}d ago`;
}

function fromDatetimeLocal(value: string): string | null {
  if (!value) return null;
  const d = new Date(value);
  // A spring-forward gap normalizes silently in Date; don't move the reminder.
  const parts = value.split(/[-T:]/).map(Number);
  const actual = [d.getFullYear(), d.getMonth() + 1, d.getDate(), d.getHours(), d.getMinutes()];
  if (actual.some((n, i) => n !== parts[i])) throw new Error('Choose a valid local date and time.');
  return d.toISOString();
}

type AssistantProps = { onNavigate: (view: 'settings') => void };

export function AssistantView(props: AssistantProps) {
  const session = useAssistantSession();
  // Replace the entire private tree on lock, including drafts, error notes
  // and outstanding command callbacks. Keep the live STOP route above it.
  return <AssistantPanel key={session.epoch} session={session} {...props} />;
}

function useAssistantSession() {
  const generation = useRef(0);
  const [epoch, setEpoch] = useState(0);
  const [status, commitStatus] = useState<AssistantStatus | null>(null);
  const unlocked = useRef(false);
  const [items, setItems] = useState<AssistantItems | null>(null);
  const [itemsError, setItemsError] = useState('');
  const stopRequested = useRef(false);
  const [planRevision, setPlanRevision] = useState(0);
  const [planRunning, setPlanRunning] = useState<string | null>(null);
  const [planProgress, setPlanProgress] = useState<string[]>([]);
  const planConversationRef = useRef<string | null>(null);
  // P4 hand-off (roadmap 2026-11-13): while an approved run is touching the
  // screen via the computer lane, a visible banner must declare the hand-off,
  // and STOP must stay one key away (Esc). The banner lives exactly as long
  // as the act does — its own result event, the run ending, or STOP.
  const [handoff, setHandoff] = useState(false);
  // Heartbeat chip (I6): "Swept N min ago" needs a clock that ticks without
  // a sweep — 30 s is enough for minute-granularity display, near-zero cost.
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  // Butter UX (2026-11-23): Refresh/Check now must show they WORKED — a busy
  // state on the buttons and a dated result line, never a silent no-op.
  const [refreshing, setRefreshing] = useState(false);
  const [refreshNote, setRefreshNote] = useState('');

  const refreshGeneration = useRef(0);
  // A lock can arrive through a status event or an in-flight command response.
  const setStatus = useCallback((next: AssistantStatus | null) => {
    if (unlocked.current && !next?.vault_unlocked) {
      setEpoch(++generation.current);
      setPlanProgress([]);
    }
    unlocked.current = !!next?.vault_unlocked;
    commitStatus(next);
    if (next && !next.vault_unlocked) {
      ++refreshGeneration.current;
      setItems(null);
      setRefreshNote('');
      setItemsError('assistant paused — the vault is locked, records are unreadable until unlock');
      setRefreshing(false);
    }
  }, []);

  const refresh = useCallback(async () => {
    const ticket = ++refreshGeneration.current;
    setRefreshing(true);
    try {

    // Status is read independently of items: a locked vault makes the list
    // throw (brief §5 honesty), and the status chips must still show it.
      const nextStatus = await tauriApi.assistantStatus().catch(() => null);
      if (ticket !== refreshGeneration.current) return;
      setStatus(nextStatus);
      if (!nextStatus?.vault_unlocked) {
        setItems(null);
        setItemsError(nextStatus ? 'assistant paused — the vault is locked, records are unreadable until unlock' : 'Assistant unavailable. Try Refresh.');
        setRefreshNote('');
        return;
      }
      setItemsError('');
      try {
        const got = await tauriApi.assistantListItems();
        if (ticket !== refreshGeneration.current) return;
        setItems(got);
        setRefreshNote(`Tracked items: ${(got.tasks ?? []).length} · Updated ${new Date().toLocaleTimeString()}`);
      } catch (e) {
        if (ticket !== refreshGeneration.current) return;
        // The vault-locked error IS the privacy state (brief §5) — shown, not hidden.
        setItems(null);
        const message = e instanceof Error ? e.message : String(e);
        if (message === 'assistant paused — the vault is locked, records are unreadable until unlock') {
          setStatus({ ...nextStatus, vault_unlocked: false });
        }
        setItemsError(message);
        setRefreshNote('');
      }
    } finally {
      if (ticket === refreshGeneration.current) setRefreshing(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    void listen<AssistantStatus>('assistant-status-changed', event => {
      if (disposed) return;
      if (event.payload.vault_unlocked && !unlocked.current) {
        // An unlock need not change the items feed. Revalidate before showing records.
        void refresh();
        return;
      }
      setStatus(event.payload);
    })
      .then(fn => { if (disposed) fn(); else unlisteners.push(fn); })
      .catch(() => {});
    void subscribeAssistantItems(() => {
      if (!disposed) void refresh();
    })
      .then(fn => { if (disposed) fn(); else unlisteners.push(fn); })
      .catch(() => {});
    // P3: live step feed while a plan's approved run executes — the SAME
    // 'agent-progress' stream the chat window subscribes to, attributed by
    // run_id (a missing run_id is shown too; a run from another window's
    // conversation is filtered out).
    void listen<PlanProgressEvent>('agent-progress', event => {
      if (disposed) return;
      const p = event.payload;
      const active = planConversationRef.current;
      if (active && p.run_id && p.run_id !== active) return;
      if (!active) return; // the feed matters only while an approved run is live
      if (p.tool.includes('computer_act')) {
        // P4 hand-off banner: raised on the act's call, cleared by its own
        // result (or the run ending / STOP — see approveAndRun's finally).
        setHandoff(p.phase === 'call');
      }
      if (!unlocked.current) return;
      setPlanProgress(prev => [
        ...prev.slice(-11),
        `${p.at} · ${p.tool} · ${p.phase} → ${p.detail}`.slice(0, 200),
      ]);
    })
      .then(fn => { if (disposed) fn(); else unlisteners.push(fn); })
      .catch(() => {});
    return () => {
      disposed = true;
      ++refreshGeneration.current;
      unlisteners.splice(0).forEach(fn => fn());
    };
  }, [refresh]);

  // P4 one-key STOP (roadmap 2026-11-13): while an approved run is live, Esc
  // is the same STOP click — it never waits for the run to finish. The stop
  // unwinds at the next step boundary in the gated lane.
  useEffect(() => {
    if (!planRunning) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return;
      const conversationId = planConversationRef.current;
      if (!conversationId) return;
      stopRequested.current = true;
      void tauriApi.harnessStopRun(conversationId).catch(() => {
        /* the card's Stop click stays as the honest fallback */
      });
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [planRunning]);

  return {
    status, setStatus, items, setItems, itemsError, refresh, refreshing, setRefreshing,
    refreshNote, setRefreshNote, refreshGeneration, planRunning, setPlanRunning,
    planProgress, setPlanProgress, planConversationRef, handoff, setHandoff, now,
    epoch, generation, unlocked, stopRequested, planRevision, setPlanRevision,
  };
}

function AssistantPanel({ onNavigate, session }: AssistantProps & {
  session: ReturnType<typeof useAssistantSession>;
}) {
  const {
    status, setStatus, items, setItems, itemsError, refresh, refreshing, setRefreshing,
    refreshNote, setRefreshNote, refreshGeneration, planRunning, setPlanRunning,
    planProgress, setPlanProgress, planConversationRef, handoff, setHandoff, now,
    epoch, generation, unlocked, stopRequested, planRevision, setPlanRevision,
  } = session;
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState('');
  const [briefingOpen, setBriefingOpen] = useState(false);
  const [draftTitle, setDraftTitle] = useState('');
  const [draftCategory, setDraftCategory] = useState('important');
  const [draftDue, setDraftDue] = useState('');
  const [prefs, setPrefs] = useState<AssistantPopupPrefs>(() => loadPopupPrefs());
  // WhatsApp read-only watcher (whatsapp_bridge.rs): status + QR dialog.
  const [wa, setWa] = useState<WaStatus | null>(null);
  const [waQrOpen, setWaQrOpen] = useState(false);
  const [waQr, setWaQr] = useState<{ state: string; qr_svg: string | null; error_note: string | null } | null>(null);
  const [waBusy, setWaBusy] = useState(false);
  const [waError, setWaError] = useState('');
  // Website connections (browser-login registry): a plain list with a single
  // "Open a website" input. The USER signs in in the browser window; the card
  // only ever shows the honest recorded status.
  const [webConns, setWebConns] = useState<WebConnection[]>([]);
  const [webSource, setWebSource] = useState('');
  const [webBusy, setWebBusy] = useState(false);
  const [webError, setWebError] = useState('');
  // Daily review card (P1, daily_review.rs): composed once per local day from
  // REAL lane data only; unconfigured lanes surface honest deferrals, never
  // invented items. The draft hour only moves when the owner types.
  const [review, setReview] = useState<AssistantReviewCard | null>(null);
  const [reviewBusy, setReviewBusy] = useState(false);
  const [reviewError, setReviewError] = useState('');
  const [reviewHourDraft, setReviewHourDraft] = useState<string | null>(null);
  // P2 personalization (2026-11-13): owner facts, style snapshot, mirror.
  // Each store is ONE encrypted vault record; every action is owner-initiated.
  const [facts, setFacts] = useState<OwnerProfileFact[]>([]);
  const [formPage, setFormPage] = useState('');
  const [formKind, setFormKind] = useState('text');
  const [fieldName, setFieldName] = useState('');
  const [fieldValue, setFieldValue] = useState('');
  const [factDraft, setFactDraft] = useState('');
  const [personalBusy, setPersonalBusy] = useState(false);
  const [personalError, setPersonalError] = useState('');
  const [style, setStyle] = useState<OwnerStyleSnapshot | null>(null);
  const [styleNote, setStyleNote] = useState('');
  const [mirrorNote, setMirrorNote] = useState('');
  const [mirrorExportPath, setMirrorExportPath] = useState('');
  const [mirrorImportPath, setMirrorImportPath] = useState('');
  // P3 proactive completion (2026-11-13): parked goals → plan cards.
  const [planEntries, setPlanEntries] = useState<OutcomeEntry[]>([]);
  const [planCards, setPlanCards] = useState<PlanCard[]>([]);

  // Butter UX (2026-11-23): the plan history collapses to one line per card —
  // only pending and live cards render fully; older ones expand on demand.
  const [showAllPlans, setShowAllPlans] = useState(false);
  const [planExpanded, setPlanExpanded] = useState<ReadonlySet<string>>(new Set());
  const VISIBLE_PLAN_CARDS = 6;
  const [planWorkspace, setPlanWorkspace] = useState<PlanWorkspace | null>(null);
  const [planBusy, setPlanBusy] = useState(false);
  const [planError, setPlanError] = useState('');
  const [planNote, setPlanNote] = useState('');
  const reviewVersion = useRef(0);
  const waVersion = useRef(0);
  const waPush = useRef<WaStatus | null>(null);
  const planVersion = useRef(0);
  // Private subscriptions and reads belong to this unlocked session only.
  useEffect(() => {
    if (!status?.vault_unlocked) return;
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    if(labControls){
    const waRead = waVersion.current;
    // WhatsApp watcher state (read-only; the backend pushes every change).
    // A pushed `linked` (pairing completed) closes the QR dialog immediately,
    // not only on the next poll tick.
    void listen<WaStatus>('wa-bridge-changed', event => {
      if (!disposed) {
        ++waVersion.current;
        waPush.current = event.payload;
        setWa(event.payload);
        if (event.payload.state === 'linked') setWaQrOpen(false);
      }
    })
      .then(fn => { if (disposed) fn(); else unlisteners.push(fn); })
      .catch(() => {});
    // Status is NOT pushed on boot — read it once (absent backend → null chip).
    tauriApi.whatsappStatus().then(s => { if (!disposed && waRead === waVersion.current) setWa(s); }).catch(() => {});
    // Website connections: read once, then follow backend pushes.
    let webVersion = 0;
    const readWebConns = () => {
      const version = ++webVersion;
      tauriApi.webConnList()
        .then(list => { if (!disposed && version === webVersion) setWebConns(list.connections ?? []); })
        .catch(() => {});
    };
    readWebConns();
    void listen('web-connections-changed', () => {
      if (!disposed) readWebConns();
    })
      .then(fn => { if (disposed) fn(); else unlisteners.push(fn); })
      .catch(() => {});
    }
    // Daily review: read the persisted card once, then follow backend pushes
    // (a sweep that prepares today's card, or the owner's "Compose now").
    const reviewRead = reviewVersion.current;
    tauriApi.assistantGetReviewCard()
      .then(r => { if (!disposed && reviewRead === reviewVersion.current) setReview(r.card); })
      .catch(() => {});
    void listen<AssistantReviewCard>('assistant-review-card', event => {
      if (disposed) return;
      ++reviewVersion.current;
      setReview(event.payload);
    })
      .then(fn => { if (disposed) fn(); else unlisteners.push(fn); })
      .catch(() => {});
    // P2 personalization: read both stores once (reads are silent-fail like
    // the other locked-vault reads; mutations surface errors in the panel).
    tauriApi.personalizationFactsList()
      .then(r => { if (!disposed) setFacts(r.facts ?? []); })
      .catch(() => {});
    tauriApi.personalizationStyleGet()
      .then(r => { if (!disposed) setStyle(r.snapshot); })
      .catch(() => {});
    // P3 plans: read the parked candidates + cards once (same read-once
    // discipline; mutations re-read explicitly).
    const planRead = ++planVersion.current;
    tauriApi.planCandidates()
      .then(res => {
        if (!disposed && planRead === planVersion.current) {
          setPlanEntries(res.entries ?? []);
          setPlanCards(res.plans ?? []);
          setPlanWorkspace(res.workspace ?? null);
        }
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisteners.splice(0).forEach(fn => fn());
    };
  }, [status?.vault_unlocked]);

  // QR dialog poll (~1×/s): the SVG rides in from our own sidecar; the
  // dialog closes itself when the phone completes the pairing.
  useEffect(() => {
    if (!waQrOpen) return;
    let disposed = false;
    const poll = window.setInterval(() => {
      void tauriApi.whatsappQr().then(qr => {
        if (disposed) return;
        setWaQr(qr);
        if (qr.state === 'linked') {
          setWaQrOpen(false);
          const version = ++waVersion.current;
          void tauriApi.whatsappStatus().then(s => {
            if (version === waVersion.current) setWa(s);
          }).catch(() => {});
        }
      }).catch(() => {});
    }, 1500);
    return () => {
      disposed = true;
      window.clearInterval(poll);
    };
  }, [waQrOpen]);

  const waLink = useCallback(async () => {
    setWaBusy(true);
    setWaError('');
    try {
      const version = ++waVersion.current;
      const result = await tauriApi.whatsappLink();
      if (version === waVersion.current) setWa(result);
      const latest = version === waVersion.current ? result : waPush.current;
      if (!latest || !['connecting', 'connecting-restore', 'qr'].includes(latest.state)) return;
      setWaQr(null);
      setWaQrOpen(true);
    } catch (e) {
      setWaError(e instanceof Error ? e.message : String(e));
    } finally {
      setWaBusy(false);
    }
  }, []);

  const waUnlink = useCallback(async () => {
    setWaBusy(true);
    setWaError('');
    try {
      const version = ++waVersion.current;
      const result = await tauriApi.whatsappUnlink();
      if (version === waVersion.current) setWa(result);
      setWaQrOpen(false);
    } catch (e) {
      setWaError(e instanceof Error ? e.message : String(e));
    } finally {
      setWaBusy(false);
    }
  }, []);

  const waChipNow = waChip(wa);

  // Website connections: open / confirm / re-check / disconnect, all through
  // the backend's honest evidence engine. The backend pushes a
  // `web-connections-changed` event after every transition, so the handler
  // above refreshes the list — no manual re-fetch needed here.

  const webOpen = useCallback(async () => {
    const source = webSource.trim();
    if (!source || webBusy) return;
    setWebBusy(true);
    setWebError('');
    try {
      await tauriApi.webConnOpen(source);
      setWebSource('');
    } catch (e) {
      setWebError(e instanceof Error ? e.message : String(e));
    } finally {
      setWebBusy(false);
    }
  }, [webSource, webBusy]);

  const webAction = useCallback(async (
    op: (id: string) => Promise<unknown>,
    id: string,
  ) => {
    if (webBusy) return;
    setWebBusy(true);
    setWebError('');
    try {
      await op(id);
    } catch (e) {
      setWebError(e instanceof Error ? e.message : String(e));
    } finally {
      setWebBusy(false);
    }
  }, [webBusy]);

  // Per-connection sign-out watch toggle (backend `web_conn_monitor`): when
  // on, an observed sign-out raises a reconnect item + an alert — the page
  // the browser ALREADY shows is read, nothing is opened in the background.
  const webToggleMonitor = useCallback(async (conn: WebConnection, enabled: boolean) => {
    if (webBusy) return;
    setWebBusy(true);
    setWebError('');
    try {
      await tauriApi.webConnMonitor(conn.id, enabled);
    } catch (e) {
      setWebError(e instanceof Error ? e.message : String(e));
    } finally {
      setWebBusy(false);
    }
  }, [webBusy]);

  const mutate = useCallback(
    async (op: (ticket: number) => Promise<AssistantItems | null>, checked = false) => {
      setBusy(true);
      setActionError('');
      const ticket = ++refreshGeneration.current;
      try {
        setRefreshing(false);
        const result = await op(ticket);
        if (result && ticket === refreshGeneration.current) {
          setItems(result);
          if (checked) setRefreshNote(`Check requested — ${new Date().toLocaleTimeString()}. Watch the sweep count for completion.`);
        }
      } catch (e) {
        if (ticket === refreshGeneration.current) setActionError(e instanceof Error ? e.message : String(e));
      } finally {
        setBusy(false);
      }
    },
    [],
  );

  // P1 Daily Review: prepare (and persist) today's card on demand — the same
  // path a sweep takes, just not gated by the once-per-day/clock checks.
  const composeReviewNow = useCallback(async () => {
    setReviewBusy(true);
    setReviewError('');
    try {
      const version = ++reviewVersion.current;
      const res = await tauriApi.assistantRunReviewNow();
      if (version !== reviewVersion.current) return;
      if (!res.card) throw new Error('Review was not saved. Refresh and try again.');
      setReview(res.card);
    } catch (e) {
      setReviewError(e instanceof Error ? e.message : String(e));
    } finally {
      setReviewBusy(false);
    }
  }, []);

  // Review hour: empty → null (lane off); otherwise validated backend-side.
  const saveReviewHour = useCallback(async () => {
    if (reviewHourDraft === null || reviewBusy) return;
    setReviewBusy(true);
    setReviewError('');
    try {
      const effective = reviewHourDraft.trim();
      const ticket = refreshGeneration.current;
      const result = await tauriApi.assistantSetReviewHour(effective === '' ? null : effective);
      if (epoch === generation.current && (!result.vault_unlocked || ticket === refreshGeneration.current)) setStatus(result);
    } catch (e) {
      setReviewError(e instanceof Error ? e.message : String(e));
    } finally {
      setReviewHourDraft(null);
      setReviewBusy(false);
    }
  }, [reviewHourDraft, reviewBusy]);

  // P2 personalization: every mutation funnels through one busy/error guard.
  const withPersonal = useCallback(async (op: () => Promise<void>) => {
    setPersonalBusy(true);
    setPersonalError('');
    try {
      await op();
    } catch (e) {
      setPersonalError(e instanceof Error ? e.message : String(e));
    } finally {
      setPersonalBusy(false);
    }
  }, []);

  const addFact = useCallback((text: string) =>
    withPersonal(async () => {
      const trimmed = text.trim();
      if (!trimmed) return;
      const res = await tauriApi.personalizationFactUpsert(null, trimmed);
      setFacts(res.facts);
      setFactDraft('');
    }), [withPersonal]);

  const saveFact = useCallback((fact: OwnerProfileFact, text: string) =>
    withPersonal(async () => {
      if (text.trim() === fact.text) return;
      const res = await tauriApi.personalizationFactUpsert(fact.fact_id, text);
      setFacts(res.facts);
    }), [withPersonal]);

  const deleteFact = useCallback((factId: string) =>
    withPersonal(async () => {
      const res = await tauriApi.personalizationFactDelete(factId);
      setFacts(res.facts);
    }), [withPersonal]);

  // Capture (and honest re-capture): pass overwrite ONLY when the owner
  // confirms the replacement — the button labels the choice directly.
  const captureStyle = useCallback((overwrite: boolean) =>
    withPersonal(async () => {
      setStyleNote('');
      const res = await tauriApi.personalizationStyleCapture(overwrite);
      setStyle(res.snapshot);
      setStyleNote(
        res.captured
          ? `Captured ${res.samples} style samples from your sent turns — editable below.`
          : (res.reason ?? 'Capture declined.'),
      );
    }), [withPersonal]);

  const editStyleSample = useCallback((sampleId: string, text: string) =>
    withPersonal(async () => {
      const res = await tauriApi.personalizationStyleSampleEdit(sampleId, text);
      setStyle(res.snapshot);
      setStyleNote('');
    }), [withPersonal]);

  const deleteStyleSample = useCallback((sampleId: string) =>
    withPersonal(async () => {
      const res = await tauriApi.personalizationStyleSampleDelete(sampleId);
      setStyle(res.snapshot);
      setStyleNote('');
    }), [withPersonal]);

  const exportMirror = useCallback(() =>
    withPersonal(async () => {
      const res = await tauriApi.knowledgeMirrorExport(mirrorExportPath.trim());
      setMirrorNote(
        `Exported ${res.exported} knowledge items to ${res.dir}${res.stopped_reason ? ` — ${res.stopped_reason}` : ''}`,
      );
    }), [withPersonal, mirrorExportPath]);

  const importMirror = useCallback(() =>
    withPersonal(async () => {
      const res = await tauriApi.knowledgeMirrorImport(mirrorImportPath.trim());
      setMirrorNote(
        `Imported ${res.imported} of ${res.files} files into the review lane (${res.source_id})${res.duplicates ? ` · ${res.duplicates} already staged` : ''}${res.refused.length ? ` · ${res.refused.length} refused` : ''}`,
      );
    }), [withPersonal, mirrorImportPath]);

  // ------------------------------------------------- P3 plan cards (2026-11-13)
  // Fast plan actions funnel through one busy/error guard (mirrors withPersonal;
  // the long RUN does not — a held busy flag would freeze STOP, which stays one
  // click away during the whole run).
  const withPlan = useCallback(async (op: () => Promise<void>) => {
    setPlanBusy(true);
    setPlanError('');
    try {
      await op();
    } catch (e) {
      setPlanError(e instanceof Error ? e.message : String(e));
    } finally {
      setPlanBusy(false);
    }
  }, []);

  const refreshPlans = useCallback(async () => {
    if (epoch !== generation.current || !unlocked.current) return;
    const version = ++planVersion.current;
    const res = await tauriApi.planCandidates();
    if (version !== planVersion.current) return;
    setPlanEntries(res.entries ?? []);
    setPlanCards(res.plans ?? []);
    setPlanWorkspace(res.workspace ?? null);
  }, []);

  const preparePlan = useCallback((entry: OutcomeEntry) =>
    withPlan(async () => {
      const res = await tauriApi.planPrepare(entry.id);
      setPlanNote(
        `Plan prepared for "${res.plan.goal}" — review exactly what it will run below; nothing has executed until you approve.`,
      );
      await refreshPlans();
    }), [withPlan, refreshPlans]);

  const rejectPlan = useCallback((plan: PlanCard) =>
    withPlan(async () => {
      await tauriApi.planRecord(plan.plan_id, 'rejected', 'the owner declined this prepared plan');
      setPlanNote('Plan rejected — the parked goal stays in the review lane.');
      await refreshPlans();
    }), [withPlan, refreshPlans]);

  // The ONE approval click: records approved + executed, then sends the card's
  // EXACT proposed message through the SAME gated harness lane the chat uses
  // (grants, budgets, verified-fence step checks, the ledger's clean-finish
  // resolution). The terminal receipt lands on the real outcome, never invented.
  const approveAndRun = useCallback(async (plan: PlanCard) => {
    if (planConversationRef.current || !unlocked.current || epoch !== generation.current) return;
    stopRequested.current = false;
    const checkLaunch = () => {
      if (stopRequested.current) throw new Error('Stopped before launch by owner');
      if (epoch !== generation.current || !unlocked.current) throw new Error('Stopped before launch: vault session ended');
    };
    setPlanRunning(plan.plan_id);
    planConversationRef.current = plan.conversation_id;
    // Stay expanded through the run + its terminal receipt (butter: the owner
    // watches the result land; it collapses only when the card ages out).
    setPlanExpanded(prev => { const n = new Set(prev); n.add(plan.plan_id); return n; });
    setPlanProgress([]);
    setPlanNote('');
    try {
      await tauriApi.planRecord(plan.plan_id, 'approved', 'the owner approved the plan card');
      checkLaunch();
      await tauriApi.planRecord(plan.plan_id, 'executed', 'resume run started in the gated harness lane');
      checkLaunch();
      await tauriApi.harnessChat(plan.proposed_message, [], plan.conversation_id, true);
      await tauriApi.planRecord(
        plan.plan_id,
        'completed',
        'run finished cleanly — the ledger resolves the goal (verified)',
      );
      setPlanNote('Plan completed — the resume run finished in the gated lane (verified receipt recorded).');
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      const stopped = /cancel|stop|abort/i.test(msg);
      try {
        await tauriApi.planRecord(plan.plan_id, stopped ? 'stopped' : 'failed', msg);
      } catch { /* the note below still reports the outcome honestly */ }
      setPlanNote(
        stopped
          ? 'Run stopped by you — the plan records the STOP receipt.'
          : `Plan run failed — the plan records the failure: ${msg}`,
      );
    } finally {
      setPlanRunning(null);
      planConversationRef.current = null;
      setHandoff(false);
      setPlanRevision(value => value + 1);
    }
  }, [epoch, generation, unlocked, stopRequested, planConversationRef, setPlanRevision, setPlanRunning, setPlanProgress, setHandoff]);

  // The live run can outlast a lock. Refresh the *current* tree on finish.
  const previousRevision = useRef(planRevision);
  useEffect(() => {
    if (previousRevision.current !== planRevision) void refreshPlans().catch(() => {});
    previousRevision.current = planRevision;
  }, [planRevision, refreshPlans]);

  const stopPlanRun = useCallback((plan: PlanCard) =>
    withPlan(async () => {
      stopRequested.current = true;
      await tauriApi.harnessStopRun(plan.conversation_id);
      if (planConversationRef.current !== plan.conversation_id) return;
      setPlanNote('STOP pressed — the run unwinds at the next step boundary.');
    }), [withPlan]);

  // Popup preview affordance: open the real floating window briefly (only
  // when the popup is enabled) so setup can be verified without an alert.
  const tryPreviewPopup = useCallback(async () => {
    if (!prefs.enabled) return;
    const existing = await ConcreteWebviewWindow.getByLabel(ASSISTANT_POPUP_LABEL).catch(() => null);
    if (existing) {
      await existing.show().catch(() => {});
    } else {
      // ensureAssistantPopup is wired on alert arrival; importing it here
      // creates the same window through the same proven path.
      void ensurePopupNow();
    }
  }, [prefs.enabled]);

  const activeTasks = (items?.tasks ?? []).filter(t => t.state === 'task' || t.state === 'snoozed');
  const manual = activeTasks.filter(t => t.origin === 'user' && t.requested_by === 'user');
  const exportManual = () => {
    if (!unlocked.current || generation.current !== epoch || !manual.length) return;
    setActionError('');
    try {
      // A narrow, explicit export, never a vault dump or provider transcript.
      const rows = manual.map(({ title, category, state, due, snooze_until }) =>
        ({ title, category, state, due, snooze_until }));
      const blob = new Blob([JSON.stringify(rows, null, 2)], { type: 'application/json' });
      const link = document.createElement('a');
      const url = URL.createObjectURL(blob);
      try {
        link.href = url;
        link.download = 'unoone-reminders.json';
        link.click();
        setRefreshNote('Download requested. Check Downloads for unoone-reminders.json.');
      } finally {
        window.setTimeout(() => URL.revokeObjectURL(url), 30_000);
      }
    } catch {
      setActionError('Download unavailable. No reminders were changed.');
    }
  };
  const byCategory = (category: string) => activeTasks.filter(t => t.category === category);
  const sections: { key: string; rows: AssistantTask[] }[] = [
    { key: 'important', rows: byCategory('important') },
    { key: 'call', rows: byCategory('call') },
    { key: 'reply', rows: byCategory('reply') },
    { key: 'deadline', rows: byCategory('deadline') },
  ];

  const visiblePlans = showAllPlans ? planCards : planCards.slice(0, VISIBLE_PLAN_CARDS);
  const disabled = !!(!status?.vault_unlocked || !items);

  return (
    <div className="view-wrapper">
      <div className="main-header">
        <h2>Assistant</h2>
        <div className="main-header-actions">
          <button className="btn btn-secondary btn-sm"
                  onClick={() => void refresh()}
                  disabled={busy || refreshing}
                  aria-busy={refreshing}>
            {refreshing ? 'Refreshing…' : 'Refresh'}
          </button>
          <button
            className="btn btn-primary btn-sm"
            onClick={() => void mutate(async ticket => {
              const next = await tauriApi.assistantDeriveNow();
              if (ticket !== refreshGeneration.current) return null;
              if (!next.vault_unlocked) {
                setStatus(next);
                return null;
              }
              return tauriApi.assistantListItems();
            }, true)}
            disabled={disabled || busy || (!labControls && (!status?.enabled || status.paused))}
            aria-busy={busy}
            data-testid="assistant-refresh-now"
          >
            {busy ? 'Checking…' : 'Check now'}
          </button>
        </div>
      </div>
      <div className="main-body" data-testid="assistant-panel">
        {status?.vault_unlocked && refreshNote && (
          <div className="ct-notice" role="status" data-testid="assistant-refresh-note">{refreshNote}</div>
        )}
        {/* ---------------------------------------------------------- status */}
        <section className="settings-section" aria-labelledby="assistant-status-title">
          <div className="settings-section-header" id="assistant-status-title">Background assistant status</div>
          <div className="settings-section-body" data-testid="assistant-status-card">
            {!status && !itemsError && <p className="ct-muted">Reading the assistant state…</p>}
            {status && (
              <>
                <div className="ct-row" data-testid="assistant-status-chips">
                  <Chip tone={status.enabled ? 'ok' : 'warn'} testId="assistant-chip-enabled">
                    {status.enabled ? 'Enabled' : 'Disabled'}
                  </Chip>
                  {!status.vault_unlocked && <Chip tone="bad" testId="assistant-chip-locked">Vault locked — paused</Chip>}
                  {status.vault_unlocked && status.paused && <Chip tone="warn" testId="assistant-chip-paused">Paused</Chip>}
                  <Chip tone={status.model_status === 'LOADED' ? 'ok' : 'neutral'} testId="assistant-chip-model">
                    Model: {status.model_status}
                  </Chip>
                  {status.chat_runs_active > 0 && (
                    <Chip tone="neutral" testId="assistant-chip-busy">Chat busy (assistant waits)</Chip>
                  )}
                  {status.quiet_hours_active && <Chip tone="neutral" testId="assistant-chip-quiet">Quiet hours</Chip>}
                  {status.enabled && !status.paused && (
                    <Chip
                      tone={!status.last_sweep ? 'warn' : !status.vault_unlocked ? 'neutral' : 'ok'}
                      testId="assistant-chip-heartbeat"
                    >
                      {status.last_sweep ? `Swept ${fmtAgo(status.last_sweep, now)} · ${status.sweeps} total` : 'Waiting for first check'}
                    </Chip>
                  )}
                </div>
                {labControls && <div className="ct-row" data-testid="assistant-connector-chips">
                  <Chip tone={status.connected_email ? 'ok' : 'neutral'} testId="assistant-chip-email">
                    {status.connected_email ? 'Email connected' : 'Email not connected'}
                  </Chip>
                  <Chip tone={status.connected_calendar ? 'ok' : 'neutral'} testId="assistant-chip-calendar">
                    {status.connected_calendar ? 'Calendar connected' : 'Calendar not connected'}
                  </Chip>
                  {typeof status.connected_web === 'number' && status.connected_web > 0 && (
                    <Chip tone="ok" testId="assistant-chip-web">
                      {status.connected_web} website{status.connected_web === 1 ? '' : 's'} connected
                    </Chip>
                  )}
                </div>}
                <details className="record-details"><summary>When checks run and how alerts work</summary>
                <p className="ct-muted" data-testid="assistant-runtime-scope">
                  With the Assistant enabled and unpaused, background checks run while UnoOne stays open and the vault is unlocked. {labControls ? 'WhatsApp is checked on each wake or roughly 90-second idle sweep; email is checked every five sweeps (about 7.5 minutes at idle).' : 'Manual reminders and parked goals work offline, without an account or loaded model. Local checks run on wake or roughly every 90 seconds at idle. No background account checks.'} Chat activity can defer suggestions. Alerts follow quiet hours, the hourly limit, popup settings, and Windows notification permissions.
                </p>
                </details>
                {(status.suppressed_alerts ?? 0) > 0 && (
                  <p className="ct-muted" data-testid="assistant-suppressed-note">
                    {status.suppressed_alerts} item{(status.suppressed_alerts ?? 0) === 1 ? '' : 's'} held by
                    the hourly alert cap since the last sweep — they appear in the list below instead of
                    popping up.
                  </p>
                )}
                {status.vault_unlocked && status.last_note && (
                  <p className="ct-muted" data-testid="assistant-last-note">
                    Last sweep {status.last_sweep ? new Date(status.last_sweep).toLocaleString() : ''}: {status.last_note}
                  </p>
                )}
                {status.vault_unlocked && status.notes.length > 0 && (
                  <ul className="assistant-notes" data-testid="assistant-notes">
                    {status.notes.map((note, idx) => (
                      <li key={idx}>{note}</li>
                    ))}
                  </ul>
                )}
                <div className="ct-row">
                  <button
                    className="btn btn-secondary btn-sm"
                    onClick={() => {
                      if (!status) return;
                      void mutate(async ticket => {
                        const next = await tauriApi.assistantSetPaused(!status.paused);
                        if (ticket !== refreshGeneration.current) return null;
                        setStatus(next);
                        if (!next.vault_unlocked) return null;
                        return tauriApi.assistantListItems();
                      });
                    }}
                    disabled={busy || !status.vault_unlocked || !status.enabled}
                    data-testid="assistant-toggle-pause"
                  >
                    {status.paused ? 'Resume assistant' : 'Pause assistant'}
                  </button>
                  <button
                    className="btn btn-secondary btn-sm"
                    onClick={() => {
                      if (!status) return;
                      void mutate(async ticket => {
                        const next = await tauriApi.assistantSetEnabled(!status.enabled);
                        if (ticket !== refreshGeneration.current) return null;
                        setStatus(next);
                        if (!next.vault_unlocked) return null;
                        return tauriApi.assistantListItems();
                      });
                    }}
                    disabled={busy || !status.vault_unlocked}
                    data-testid="assistant-toggle-enabled"
                  >
                    {status.enabled ? 'Disable assistant' : 'Enable assistant'}
                  </button>
                </div>
              </>
            )}
          </div>
        </section>

        {itemsError && <div className="ct-alert" role="alert" data-testid="assistant-vault-locked">{itemsError}</div>}
        {planRunning && !visiblePlans.some(card => card.plan_id === planRunning) && (
          <div className="ct-alert" role="alert">
            {handoff ? 'Hand-off: the assistant is acting inside the granted workspace.' : 'A plan is running.'} Press Esc to stop.
            <button data-testid="plan-stop" onClick={() => {
              const id = planConversationRef.current;
              stopRequested.current = true;
              if (id) void tauriApi.harnessStopRun(id).catch(() => {});
            }}>Stop</button>
          </div>
        )}
        {status?.vault_unlocked && <>
        {actionError && <div className="ct-alert" role="alert">{actionError}</div>}
        <section className="settings-section" aria-labelledby="assistant-briefing-title">
          <div className="settings-section-header" id="assistant-briefing-title">On-demand briefing</div>
          <div className="settings-section-body">
            <button type="button" className="btn btn-secondary btn-sm" data-testid="brief-toggle"
              aria-expanded={briefingOpen} onClick={() => setBriefingOpen(open => !open)}>
              {briefingOpen ? 'Close and clear briefing' : 'Review local tasks · optionally add Gmail & Calendar'}
            </button>
            {briefingOpen && <AssistantBriefing tasks={items?.tasks} review={review}
              setOpen={setBriefingOpen} />}
          </div>
        </section>
        {/* ---------------------------------------------------------- add */}
        <section className="settings-section" aria-labelledby="assistant-add-title">
          <div className="settings-section-header" id="assistant-add-title">Manual reminders</div>
          <div className="settings-section-body">
            <p className="ct-muted" id="assistant-local-note">Leave the date blank for a checklist item. Dates use local time. Alerts follow the configured lead time, not an exact alarm. {(!status.enabled || status.paused) && 'Checks are off. Saved items stay here until you enable and resume the assistant.'}</p>
            <form
              className="assistant-add-form"
              data-testid="assistant-add-form"
              onSubmit={e => {
                e.preventDefault();
                if (busy || !draftTitle.trim()) return;
                void mutate(async () => {
                  const next = await tauriApi.assistantAddItem({
                    title: draftTitle.trim(),
                    category: draftCategory,
                    due: fromDatetimeLocal(draftDue),
                  });
                  setDraftTitle('');
                  setDraftDue('');
                  if (generation.current === epoch && unlocked.current) setRefreshNote('Manual item saved in the vault.');
                  return next;
                });
              }}
            >
              <input
                className="assistant-input assistant-input-title"
                aria-label="Reminder title"
                aria-describedby="assistant-local-note"
                maxLength={160}
                required
                disabled={busy}
                placeholder="What should the assistant track?"
                value={draftTitle}
                onChange={e => setDraftTitle(e.target.value)}
                data-testid="assistant-add-title"
              />
              <select
                className="assistant-input"
                disabled={busy}
                value={draftCategory}
                onChange={e => setDraftCategory(e.target.value)}
                aria-label="Category"
                data-testid="assistant-add-category"
              >
                <option value="important">Important</option>
                <option value="call">Call</option>
                <option value="reply">Reply / follow-up</option>
                <option value="deadline">Deadline</option>
              </select>
              <input
                type="datetime-local"
                className="assistant-input"
                disabled={busy}
                value={draftDue}
                onChange={e => setDraftDue(e.target.value)}
                aria-label="Due (optional)"
                data-testid="assistant-add-due"
              />
              <button className="btn btn-primary btn-sm" type="submit" data-testid="assistant-add-submit" disabled={busy || !draftTitle.trim()}>
                Add
              </button>
            </form>
            <div className="ct-row">
              <button className="btn btn-secondary btn-sm" type="button" data-testid="assistant-export-manual"
                disabled={busy || refreshing || !manual.length} aria-describedby="assistant-export-note" onClick={exportManual}>
                Download manual reminders ({manual.length})
              </button>
              <span className="ct-muted" id="assistant-export-note">Unencrypted JSON outside the vault. Open manual items only: title, category, status and times. Choose a private location.</span>
            </div>
          </div>
        </section>

        {/* ---------------------------------------------------------- items */}
        {items && sections.map(section => (
          <section className="settings-section" key={section.key} aria-labelledby={`assistant-sec-${section.key}`}>
            <div className="settings-section-header" id={`assistant-sec-${section.key}`}>
              {CATEGORY_LABEL[section.key]} <span className="ct-muted">({section.rows.length})</span>
            </div>
            <div className="settings-section-body">
              {section.rows.length === 0 && <p className="ct-muted" data-testid={`assistant-empty-${section.key}`}>Nothing open here.</p>}
              <ul className="assistant-items">
                {section.rows.map(task => (
                  <li className="assistant-item" key={task.id} data-testid={`assistant-item-${task.id}`}>
                    <div className="assistant-item-main">
                      <span className="assistant-item-title" title={task.title}>{task.title}</span>
                      <span className="assistant-item-meta">
                        {task.state === 'snoozed' && task.snooze_until && (
                          <Chip tone="neutral" testId="assistant-chip-snoozed">
                            snoozed until {fmtDue(null, task.snooze_until)}
                          </Chip>
                        )}
                        {task.due && (
                          <Chip tone="neutral" testId="assistant-chip-due">
                            {DUE_KIND_LABEL[task.due_kind ?? ''] ?? ''} {fmtDue(task.due, null)}
                          </Chip>
                        )}
                        <Chip tone={task.requested_by === 'user' ? 'ok' : 'neutral'} testId="assistant-chip-requested">
                          {task.requested_by === 'user' ? 'you asked' : 'suggested'}
                        </Chip>
                        {task.evidence.map((ev, idx) => (
                          <Chip
                            key={idx}
                            tone="neutral"
                            testId={idx === 0 ? 'assistant-chip-evidence' : undefined}
                          >
                            {ev.source}
                          </Chip>
                        ))}
                      </span>
                      {(task.detail || task.why || task.evidence[0]?.snippet) && (
                        <div className="assistant-item-detail">
                          {task.evidence[0]?.snippet && <div className="assistant-quote" title={task.evidence[0].snippet}>“{task.evidence[0].snippet}”</div>}
                          {task.detail && <div>{task.detail}</div>}
                          {task.why && <div className="ct-muted">{task.why}</div>}
                        </div>
                      )}
                    </div>
                    <span className="assistant-item-actions">
                      <button
                        className="btn btn-secondary btn-sm"
                        onClick={() => void mutate(() => tauriApi.assistantItemComplete(task.id))}
                        disabled={busy}
                        aria-label={`Mark ${task.title} done`}
                      >
                        Done
                      </button>
                      <button
                        className="btn btn-secondary btn-sm"
                        onClick={() => void mutate(() => tauriApi.assistantItemSnooze(task.id, 30))}
                        disabled={busy}
                        aria-label={`Snooze ${task.title} 30 minutes`}
                      >
                        Snooze 30 min
                      </button>
                      <button
                        className="btn btn-ghost btn-sm"
                        onClick={() => void mutate(() => tauriApi.assistantItemReject(task.id))}
                        disabled={busy}
                        aria-label={`Dismiss ${task.title}`}
                      >
                        Dismiss
                      </button>
                    </span>
                  </li>
                ))}
              </ul>
            </div>
          </section>
        ))}

        {/* -------------------------------------------------- daily review */}
        <section className="settings-section" aria-labelledby="assistant-review-title">
          <div className="settings-section-header" id="assistant-review-title">Daily review</div>
          <div className="settings-section-body" data-testid="assistant-review-card-section">
            {!review && (
              <p className="ct-muted" data-testid="assistant-review-empty">
                No review card yet. {labControls ? 'Scheduled reviews use a connector sweep when available. Compose now checks parked goals only.' : 'Local reviews show parked goals and up to eight open manual reminders. No account is checked.'} Compose now replaces today’s review.
              </p>
            )}
            {review && (
              <>
                <ul className="assistant-notes" data-testid="assistant-review-items">
                  {review.items.map((it, idx) => (
                    <li key={idx}>
                      <Chip tone="neutral">
                        {REVIEW_SECTION_LABEL[it.section] ?? it.section}
                      </Chip>{' '}
                      {it.title}
                      {it.evidence && <div className="ct-muted">{it.evidence}</div>}
                    </li>
                  ))}
                  {review.items.length === 0 && (
                    <li className="ct-muted">The lanes held nothing today — no items.</li>
                  )}
                </ul>
                {review.deferred.length > 0 && (
                  <p className="ct-muted" data-testid="assistant-review-deferred">
                    Deferred: {review.deferred.join('; ')}
                  </p>
                )}
                <p className="ct-muted">
                  Prepared {new Date(review.composed_at).toLocaleString()} · {review.review_date}
                </p>
              </>
            )}
            {reviewError && <div className="ct-alert" role="alert">{reviewError}</div>}
            <div className="ct-row" data-testid="assistant-review-controls">
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => { void composeReviewNow(); }}
                disabled={reviewBusy}
                title="Replace today’s review with a local review"
                data-testid="assistant-compose-review"
              >
                {reviewBusy ? 'Preparing…' : 'Compose now'}
              </button>
              <label htmlFor="assistant-review-hour" style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
                Review hour (clear to disable)
                <input
                  id="assistant-review-hour"
                  type="time"
                  value={reviewHourDraft ?? (status.review_hour === undefined ? '07:00' : status.review_hour ?? '')}
                  disabled={reviewBusy}
                  onChange={e => setReviewHourDraft(e.target.value)}
                  onBlur={() => void saveReviewHour()}
                  data-testid="assistant-review-hour"
                />
              </label>
            </div>
          </div>
        </section>

        {/* -------------------------------------------------- plans (P3) */}
        <section className="settings-section" aria-labelledby="plans-title">
          <div className="settings-section-header" id="plans-title">Plans</div>
          <div className="settings-section-body" data-testid="plans-section">
            <details className="ct-muted" style={{ marginBottom: 8 }}>
              <summary style={{ cursor: 'pointer' }}>What Plans are (one line)</summary>
              <p>Parked goals from your full-access runs, prepared into plan cards.
              Nothing runs until you approve once — then execution rides the same
              gated lane with verified-fence step checks, dated receipts, and one-click Stop.</p>
            </details>
            {handoff && (
              <div className="ct-alert" role="alert" data-testid="hand-off-banner">
                Hand-off: the assistant is acting inside the granted workspace —
                press Esc (one-key stop) or the card's Stop button to end it.
              </div>
            )}
            {planEntries.length > 0 && planWorkspace && (
              <p className="ct-muted" data-testid="plan-workspace">
                Prepared cards carry the real access surface:{' '}
                {planWorkspace.user_granted ?? planWorkspace.effective_root ??
                  planWorkspace.default_root ?? 'the default agent workspace'}
                {planWorkspace.error ? ` (workspace snapshot: ${planWorkspace.error})` : ''}
              </p>
            )}
            {planCards.length === 0 && planEntries.length === 0 && (
              <p className="ct-muted" data-testid="plans-empty">
                Nothing parked and no plans yet. When a full-access run stops
                blocked or stopped, its goal parks here as a candidate.
              </p>
            )}
            {planEntries.length > 0 && (
              <ul className="assistant-notes" data-testid="plan-candidates">
                {planEntries.map(entry => (
                  <li key={entry.id} data-testid={'plan-candidate-' + entry.id}>
                    <div className="ct-row">
                      <span>“{entry.goal}”</span>
                      <button
                        className="btn btn-secondary btn-sm"
                        onClick={() => { void preparePlan(entry); }}
                        disabled={planBusy || personalBusy || planRunning !== null}
                        data-testid="plan-prepare"
                      >
                        Prepare plan
                      </button>
                    </div>
                    {entry.needs && <span className="ct-muted">Gate: {entry.needs}</span>}
                  </li>
                ))}
              </ul>
            )}
            <ul className="assistant-notes" data-testid="plan-list">
              {visiblePlans.map((card) => {
                const state = card.receipts.length > 0
                  ? card.receipts[card.receipts.length - 1].event
                  : 'prepared';
                const isPending = state === 'prepared';
                const isLive = planRunning === card.plan_id;
                if (!isPending && !isLive && !planExpanded.has(card.plan_id)) {
                  return (
                    <li key={card.plan_id} data-testid={'plan-card-' + card.plan_id}>
                      <div className="ct-row" style={{ alignItems: 'baseline' }}>
                        <Chip
                          tone={state === 'completed' ? 'ok' : state === 'failed' ? 'bad' : 'neutral'}
                          testId="plan-status"
                        >
                          {state}
                        </Chip>
                        <button
                          className="btn-ghost"
                          style={{ cursor: 'pointer', background: 'none', border: 'none', textAlign: 'left', padding: 0 }}
                          aria-expanded="false"
                          data-testid={'plan-expand-' + card.plan_id}
                          onClick={() => setPlanExpanded(prev => { const n = new Set(prev); n.add(card.plan_id); return n; })}
                        >
                          {card.goal.length > 90 ? card.goal.slice(0, 90) + '…' : card.goal}
                        </button>
                      </div>
                    </li>
                  );
                }
                return (
                  <li key={card.plan_id} data-testid={'plan-card-' + card.plan_id}>
                    <div className="ct-row">
                      <Chip
                        tone={state === 'completed' ? 'ok' : state === 'failed' ? 'bad' : 'neutral'}
                        testId="plan-status"
                      >
                        {state}
                      </Chip>
                      {state === 'completed' && (
                        <Chip tone="ok" testId="plan-verified">verified</Chip>
                      )}
                      {state === 'executed' && planRunning === card.plan_id && (
                        <Chip tone="warn" testId="plan-live">running…</Chip>
                      )}
                    </div>
                    <div data-testid="plan-goal">“{card.goal}”</div>
                    {card.declared_need && (
                      <div className="ct-muted" data-testid="plan-need">Gate: {card.declared_need}</div>
                    )}
                    <pre className="ct-code" data-testid="plan-message">{card.proposed_message}</pre>
                    <ul className="ct-muted" data-testid="plan-lanes">
                      {card.lanes.map(lane => <li key={lane}>{lane}</li>)}
                    </ul>
                    <ul className="ct-muted" data-testid="plan-receipts">
                      {card.receipts.map((r, i) => (
                        <li key={r.event + i} data-testid="plan-receipt">
                          {r.event} · {r.at}{r.detail ? ` · ${r.detail}` : ''}
                        </li>
                      ))}
                    </ul>
                    {state === 'prepared' && (
                      <div className="ct-row">
                        <button
                          className="btn btn-primary btn-sm"
                          onClick={() => { void approveAndRun(card); }}
                          disabled={planBusy || personalBusy || planRunning !== null}
                          data-testid="plan-approve"
                        >
                          Approve &amp; run
                        </button>
                        <button
                          className="btn btn-secondary btn-sm"
                          onClick={() => { void rejectPlan(card); }}
                          disabled={planBusy || personalBusy || planRunning !== null}
                          data-testid="plan-reject"
                        >
                          Reject
                        </button>
                      </div>
                    )}
                    {planRunning === card.plan_id && (
                      <div>
                        <button
                          className="btn btn-secondary btn-sm"
                          onClick={() => { void stopPlanRun(card); }}
                          disabled={planBusy}
                          data-testid="plan-stop"
                        >
                          Stop
                        </button>
                        <ul className="ct-muted" data-testid="plan-progress">
                          {planProgress.map((step, i) => <li key={step + i}>{step}</li>)}
                        </ul>
                      </div>
                    )}
                  </li>
                );
              })}
              {!showAllPlans && planCards.length > VISIBLE_PLAN_CARDS && (
                <li key="__show-older">
                  <button
                    className="btn btn-secondary btn-sm"
                    onClick={() => setShowAllPlans(true)}
                    data-testid="plan-show-older"
                  >
                    Show all {planCards.length} plans
                  </button>
                </li>
              )}
            </ul>
            {planNote && <p className="ct-muted" data-testid="plan-note">{planNote}</p>}
            {planError && <div className="ct-alert" role="alert" data-testid="plan-error">{planError}</div>}
          </div>
        </section>

        {/* --------------------------------------------- personalization */}
        <section className="settings-section" aria-labelledby="personalization-title">
          <div className="settings-section-header" id="personalization-title">Personalization</div>
          <div className="settings-section-body" data-testid="personalization-section">
            <p className="ct-muted">
              Only what you type and confirm is kept here — profile facts, how you
              write, and a readable copy of your knowledge on request. Everything
              stays in your encrypted vault record.
            </p>

            <h4>Profile facts ({facts.length})</h4>
            {facts.length === 0 && (
              <p className="ct-muted" data-testid="personalization-facts-empty">
                No facts yet. Add short, true lines about you — nothing is
                inferred or invented.
              </p>
            )}
            {facts.length > 0 && (
              <ul className="assistant-notes" data-testid="personalization-facts-list">
                {facts.map(fact => (
                  <li key={fact.fact_id} data-testid={'personalization-fact-' + fact.fact_id}>
                    <input
                      className="ct-input"
                      defaultValue={fact.text}
                      onBlur={e => { void saveFact(fact, e.target.value); }}
                      data-testid="personalization-fact-input"
                      aria-label="Edit this fact"
                    />
                    <button
                      className="btn btn-secondary btn-sm"
                      onClick={() => { void deleteFact(fact.fact_id); }}
                      disabled={personalBusy}
                      data-testid="personalization-fact-delete"
                    >
                      Delete
                    </button>
                  </li>
                ))}
              </ul>
            )}
            <div className="ct-row" data-testid="personalization-fact-new-row">
              <input
                className="ct-input"
                placeholder="Add a fact about you…"
                value={factDraft}
                onChange={e => setFactDraft(e.target.value)}
                onKeyDown={e => { if (e.key === 'Enter') { void addFact(factDraft); } }}
                data-testid="personalization-fact-new"
                aria-label="New fact"
              />
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => { void addFact(factDraft); }}
                disabled={personalBusy || !factDraft.trim()}
                data-testid="personalization-fact-add"
              >
                {personalBusy ? 'Saving…' : 'Add'}
              </button>
            </div>

            <details>
              <summary>Save a field for a specific form</summary>
              <p className="ct-muted">Only save non-secret details for a page you trust. The page can read fields as soon as they are entered. Save each field once, then ask “Fill this form using my saved details”. This does not authorize submission. Remove saved fields in Profile facts above.</p>
              <label>Exact page URL<input className="ct-input" value={formPage} onChange={e => setFormPage(e.target.value)} placeholder="https://example.org/form" /></label>
              <label>Visible label<input className="ct-input" value={fieldName} maxLength={72} onChange={e => setFieldName(e.target.value)} /></label>
              <label>Control<select className="ct-input" value={formKind} onChange={e => { setFormKind(e.target.value); setFieldValue(''); }}>
                <option value="text">Text</option><option value="email">Email</option><option value="tel">Phone</option><option value="date">Date</option><option value="select">Dropdown</option><option value="checkbox">Checkbox</option><option value="radio">Radio option</option>
              </select></label>
              <label>Desired value{['checkbox', 'radio'].includes(formKind)
                ? <select className="ct-input" value={fieldValue} onChange={e => setFieldValue(e.target.value)}><option value="">Choose</option><option value="true">Checked</option>{formKind === 'checkbox' && <option value="false">Unchecked</option>}</select>
                : <input type={formKind === 'date' ? 'date' : 'text'} className="ct-input" maxLength={160} value={fieldValue} onChange={e => setFieldValue(e.target.value)} />}</label>
              <button type="button" className="btn btn-secondary btn-sm" disabled={personalBusy || !formPage.trim() || !fieldName.trim() || !fieldValue.trim()} onClick={() => { void withPersonal(async () => {
                const u = new URL(formPage.trim());
                if (u.username || u.password || u.search || u.hash || (u.protocol !== 'https:' && !(u.protocol === 'http:' && u.hostname === '127.0.0.1' && u.port))) throw new Error('Use a trusted HTTPS page without credentials, query or fragment.');
                const prefix = `For ${u.href} | ${formKind} ${fieldName.trim()}: `;
                const text = prefix + fieldValue.trim();
                if (text.length > 390 || fieldName.includes(':') || facts.some(f => f.text.toLowerCase().startsWith(prefix.toLowerCase()))) throw new Error('Check field length, label and existing entries.');
                const res = await tauriApi.personalizationFactUpsert(null, text);
                setFacts(res.facts); setFieldName(''); setFieldValue('');
              }); }}>Save for this page</button>
            </details>
            <h4>Style snapshot</h4>
            {!style && (
              <p className="ct-muted" data-testid="personalization-style-status">
                No snapshot yet — capture takes your own sent turns (up to 40,
                redacted) as a reference for how you write. Assistant replies are
                never a style source.
              </p>
            )}
            {style && (
              <>
                <p className="ct-muted" data-testid="personalization-style-status">
                  {style.samples.length} sample{style.samples.length === 1 ? '' : 's'} captured{' '}
                  {new Date(style.created_at).toLocaleString()}.
                </p>
                <ul className="assistant-notes" data-testid="personalization-style-list">
                  {style.samples.map(sample => (
                    <li key={sample.sample_id} data-testid={'personalization-style-sample-' + sample.sample_id}>
                      <input
                        className="ct-input"
                        defaultValue={sample.text}
                        onBlur={e => { void editStyleSample(sample.sample_id, e.target.value); }}
                        data-testid="personalization-style-edit"
                        aria-label="Edit this style sample"
                      />
                      {sample.edited && <Chip tone="neutral" testId="personalization-style-edited">edited</Chip>}
                      <button
                        className="btn btn-secondary btn-sm"
                        onClick={() => { void deleteStyleSample(sample.sample_id); }}
                        disabled={personalBusy}
                        data-testid="personalization-style-delete"
                      >
                        Delete
                      </button>
                    </li>
                  ))}
                </ul>
              </>
            )}
            <div className="ct-row">
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => { void captureStyle(!!style); }}
                disabled={personalBusy}
                data-testid="personalization-style-capture"
              >
                {style ? 'Re-capture style' : 'Capture style'}
              </button>
              {styleNote && <span className="ct-muted" data-testid="personalization-style-note">{styleNote}</span>}
            </div>

            <h4>Knowledge mirror (readable folder)</h4>
            <p className="ct-muted">
              Export your active knowledge items as plain files with a manifest,
              or import a mirror back into the review lane — the importer
              verifies every file against its manifest hash. Your encrypted
              vault stays the canonical store.
            </p>
            <div className="ct-row" data-testid="personalization-mirror-row">
              <input
                className="ct-input"
                placeholder="Folder to export the mirror into…"
                value={mirrorExportPath}
                onChange={e => setMirrorExportPath(e.target.value)}
                data-testid="personalization-mirror-export-dir"
                aria-label="Mirror export folder"
              />
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => { void exportMirror(); }}
                disabled={personalBusy || !mirrorExportPath.trim()}
                data-testid="personalization-mirror-export"
              >
                Export
              </button>
            </div>
            <div className="ct-row">
              <input
                className="ct-input"
                placeholder="Mirror folder to import…"
                value={mirrorImportPath}
                onChange={e => setMirrorImportPath(e.target.value)}
                data-testid="personalization-mirror-import-dir"
                aria-label="Mirror import folder"
              />
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => { void importMirror(); }}
                disabled={personalBusy || !mirrorImportPath.trim()}
                data-testid="personalization-mirror-import"
              >
                Import
              </button>
            </div>
            {mirrorNote && <p className="ct-muted" data-testid="personalization-mirror-note">{mirrorNote}</p>}

            {personalError && <div className="ct-alert" role="alert" data-testid="personalization-error">{personalError}</div>}
          </div>
        </section>



        {/* ---------------------------------------------------- accounts + popup */}
        <section className="settings-section" aria-labelledby="assistant-accounts-title">
          <div className="settings-section-header" id="assistant-accounts-title">Connected accounts</div>
          <div className="settings-section-body">
            {!labControls ? <p className="ct-muted" data-testid="assistant-accounts-state">Background account reads are off. Manage existing links below or review available connections in Settings.</p> : status ? (
              <p className="ct-muted" data-testid="assistant-accounts-state">
                {status.connected_email || status.connected_calendar
                  ? 'Reading your connected accounts read-only through the encrypted vault — never writing to them.'
                  : 'No account connected.'}
              </p>
            ) : (
              <p className="ct-muted">Reading…</p>
            )}
            <button className="btn btn-secondary btn-sm" onClick={() => onNavigate('settings')} data-testid="assistant-open-settings">
              Open Settings
            </button>
            {labControls ? <>
            {/* ------------------------------------------ WhatsApp (read-only) */}
            <div className="ct-row" data-testid="assistant-accounts-wa">
              {waChipNow && <Chip tone={waChipNow.tone} testId="wa-chip">{waChipNow.text}</Chip>}
              {labControls && !wa?.session_saved && wa?.state !== 'qr' && (
                <button className="btn btn-secondary btn-sm" onClick={() => void waLink()} disabled={waBusy || wa?.node_available === false} data-testid="wa-link">
                  Link WhatsApp (QR)
                </button>
              )}
              {wa?.session_saved && (
                <button className="btn btn-ghost btn-sm" onClick={() => void waUnlink()} disabled={waBusy} data-testid="wa-unlink">
                  Forget this link
                </button>
              )}
            </div>
            {labControls && wa?.node_available === false && (
              <p className="ct-muted" data-testid="wa-no-node">
                WhatsApp linking needs the Node runtime on this machine.
              </p>
            )}
            {waError && <div className="ct-alert" role="alert" data-testid="wa-error">{waError}</div>}
            {labControls && <p className="ct-muted" data-testid="wa-note">
              Read-only: the assistant never sends WhatsApp messages. Forgetting the link
              also removes this device in WhatsApp → Linked devices.
            </p>}
            {labControls && waQrOpen && (
              <div className="wa-qr-dialog" data-testid="wa-qr-dialog" role="dialog" aria-label="Link WhatsApp">
                <p>Open WhatsApp on your phone → Linked devices → Link a device, and scan:</p>
                {waQr?.qr_svg ? (
                  <img
                    className="wa-qr-img"
                    data-testid="wa-qr-img"
                    src={`data:image/svg+xml;utf8,${encodeURIComponent(waQr.qr_svg)}`}
                    alt="WhatsApp link QR"
                  />
                ) : (
                  <p className="ct-muted" data-testid="wa-qr-waiting">Waiting for the QR…</p>
                )}
                {waQr?.error_note && <p className="ct-muted">{waQr.error_note}</p>}
                <button className="btn btn-secondary btn-sm" onClick={() => setWaQrOpen(false)} data-testid="wa-qr-close">
                  Close
                </button>
              </div>
            )}
            {/* --------------------------------- Websites (browser-login) */}
            {labControls && <div className="ct-row" data-testid="web-conn-connect">
              <input
                className="assistant-input"
                placeholder="Open a website — name (notion, gmail…) or address"
                value={webSource}
                onChange={e => setWebSource(e.target.value)}
                onKeyDown={e => { if (e.key === 'Enter') void webOpen(); }}
                aria-label="Website to open"
                data-testid="web-conn-input"
              />
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => void webOpen()}
                disabled={webBusy || !webSource.trim()}
                data-testid="web-conn-open-button"
              >
                Open
              </button>
            </div>}
            {webError && <p className="ct-alert" role="alert" data-testid="web-conn-error">{webError}</p>}
            {webConns.map(conn => (
              <div key={conn.id} data-testid={`web-conn-${conn.service}`}>
                <div className="ct-row">
                  <Chip tone={webChip(conn).tone} testId={`web-conn-${conn.service}-chip`}>
                    {conn.display_name}: {webChip(conn).text}
                  </Chip>
                  {labControls && (conn.status === 'needs_verification' || conn.status === 'waiting_for_login') && (
                    <button
                      className="btn btn-secondary btn-sm"
                      disabled={webBusy}
                      onClick={() => void webAction(tauriApi.webConnConfirm, conn.id)}
                      data-testid={`web-conn-${conn.service}-confirm`}
                    >
                      Confirm sign-in
                    </button>
                  )}
                  {labControls && conn.status === 'connected' && (
                    <button
                      className="btn btn-ghost btn-sm"
                      disabled={webBusy}
                      onClick={() => void webAction(tauriApi.webConnCheck, conn.id)}
                      data-testid={`web-conn-${conn.service}-check`}
                    >
                      Re-check
                    </button>
                  )}
                  {labControls && <button
                    className="btn btn-ghost btn-sm"
                    disabled={webBusy}
                    onClick={() => void webToggleMonitor(conn, !conn.monitoring_enabled)}
                    title={
                      conn.monitoring_enabled
                        ? 'Alerts on: an observed sign-out raises a reconnect item and alerts you (only the page the browser already shows is read).'
                        : 'Alerts off: enable to be alerted when a sign-out is observed on this site.'
                    }
                    data-testid={`web-conn-${conn.service}-monitor`}
                  >
                    {conn.monitoring_enabled ? 'Sign-out alerts: on' : 'Sign-out alerts: off'}
                  </button>}
                  <button
                    className="btn btn-ghost btn-sm"
                    disabled={webBusy}
                    onClick={() => void webAction(tauriApi.webConnDisconnect, conn.id)}
                    data-testid={`web-conn-${conn.service}-disconnect`}
                  >
                    Disconnect
                  </button>
                </div>
                {conn.status_note && (
                  <p className="ct-muted" data-testid={`web-conn-${conn.service}-note`}>
                    {conn.status_note}
                  </p>
                )}
              </div>
            ))}
            {labControls && webConns.length === 0 && (
              <p className="ct-muted" data-testid="web-conn-empty">
                No websites connected yet: open one, sign in yourself in the browser window, and it appears here.
              </p>
            )}
            {labControls && <p className="ct-muted" data-testid="web-conn-note">
              A website connection is a login you make in UnoOne's own browser — your credentials are never asked
              for, typed, or stored. Disconnecting removes only this record; it does not sign the site out
              (sign out in the browser window). Sign-out alerts, when toggled on for a connection, watch only the
              page the browser already has open — nothing is opened or navigated in the background.
            </p>}
            </> : status?.vault_unlocked ? <LocalConnections /> : null}
          </div>
        </section>

        <section className="settings-section" aria-labelledby="assistant-popup-title">
          <div className="settings-section-header" id="assistant-popup-title">Alert popup</div>
          <div className="settings-section-body">
            <label className="assistant-check" data-testid="assistant-popup-enabled-toggle">
              <input
                type="checkbox"
                checked={prefs.enabled}
                onChange={e => {
                  const next = { ...prefs, enabled: e.target.checked };
                  setPrefs(next);
                  savePopupPrefs(next);
                  // Best-effort persistence of the same pref to the vault
                  // runtime record too, so the choice survives a lock and a
                  // restart (brief §5: structured records are authoritative).
                  if (!next.enabled) void hideAssistantPopup();
                  void tauriApi
                    .assistantSetPopupEnabled(next.enabled)
                    .catch(() => {});
                }}
              />
              Show a floating popup when something needs you
            </label>
            <label className="assistant-check" data-testid="assistant-popup-top-toggle">
              <input
                type="checkbox"
                checked={prefs.always_on_top}
                onChange={e => {
                  const next = { ...prefs, always_on_top: e.target.checked };
                  setPrefs(next);
                  savePopupPrefs(next);
                  void setExistingPopupTop(next.always_on_top);
                }}
              />
              Keep the popup above other windows
            </label>
            <button className="btn btn-secondary btn-sm" onClick={() => void tryPreviewPopup()} disabled={!prefs.enabled} data-testid="assistant-popup-preview">
              Show me a preview
            </button>
            <p className="ct-muted">
              The popup never steals focus while you type, remembers where you dragged it, and stays quiet during
              quiet hours (Settings → Assistant alerts). A locked vault pauses everything — no record is readable
              or alerted while it is locked.
            </p>
          </div>
        </section>
        </>}
      </div>
    </div>
  );
}

/** One-shot helpers kept out of the render path. */
async function ensurePopupNow(): Promise<void> {
  try {
    await ensureAssistantPopup();
  } catch {
    /* popup refused — the badge and panel still carry the item */
  }
}

async function setExistingPopupTop(on: boolean): Promise<void> {
  try {
    const existing = await ConcreteWebviewWindow.getByLabel(ASSISTANT_POPUP_LABEL).catch(() => null);
    if (existing) await existing.setAlwaysOnTop(on).catch(() => {});
  } catch {
    /* noop */
  }
}

async function subscribeAssistantItems(handler: () => void) {
  return listen('assistant-items-changed', () => handler());
}
