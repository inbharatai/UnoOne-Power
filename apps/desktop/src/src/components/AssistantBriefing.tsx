import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import type { AssistantReviewCard, AssistantTask } from '../lib/tauri';

const sources = [
  { action: 'inbox', name: 'Gmail', limit: 3, scope: 'https://www.googleapis.com/auth/gmail.readonly',
    detail: 'Inbox · list up to 50 IDs, fetch up to 3 full messages for subjects only' },
  { action: 'agenda', name: 'Calendar', limit: 50, scope: 'https://www.googleapis.com/auth/calendar.readonly',
    detail: 'Primary · next 7 days, up to 50 event starts and titles' },
] as const;
type Source = typeof sources[number];
type Request = { action: 'inspect' } | { action: Source['action']; binding: string };
type Access = { account: string | null; binding: string; configured: boolean; scopes: string[]; required: string[] };
type Snapshot = { rows: string[]; at: string } | { error: string };

function read(request: Request) {
  return invoke<{ view: Access; used?: string; rows?: string[] }>('safe_account', { request });
}
function valid(view: Access) {
  return typeof view?.binding === 'string' && !!view.binding.trim() && Array.isArray(view.scopes)
    && sources.every((source, i) => view.required?.[i] === source.scope);
}
function granted(view: Access, source: Source) {
  return view.configured === true && typeof view.account === 'string' && !!view.account.trim() && view.scopes.includes(source.scope);
}

// Keep provider data inside the disposable briefing, never in the review card,
// task store, alerts, exports or a model prompt. No automatic reads or retries.
export function AssistantBriefing({ tasks, review, setOpen }: {
  tasks?: AssistantTask[]; review: AssistantReviewCard | null; setOpen: (open: boolean) => void;
}) {
  const [access, setAccess] = useState<Access>();
  const [results, setResults] = useState<Partial<Record<Source['action'], Snapshot>>>({});
  const [busy, setBusy] = useState('');
  const [notice, setNotice] = useState('');
  const pending = useRef(false);
  const serial = useRef(0);
  useEffect(() => {
    let disposed = false;
    const invalidate = () => { ++serial.current; };
    const stop = listen('unoone-session-locked', () => {
      if (!disposed) { ++serial.current; setOpen(false); }
    }).catch(() => undefined);
    return () => { disposed = true; invalidate(); void stop.then(off => off?.()); };
  }, [setOpen]);

  async function run(source?: Source) {
    if (pending.current || (source && (!access || !granted(access, source)))) return;
    pending.current = true;
    const id = ++serial.current;
    setNotice('');
    setBusy(source ? `Waiting for ${source.name} approval or response…` : 'Checking local permissions…');
    if (source) setResults(old => ({ ...old, [source.action]: undefined }));
    else { setAccess(undefined); setResults({}); }
    try {
      if (!source || !access) {
        const { view } = await read({ action: 'inspect' });
        if (id !== serial.current) return;
        if (!valid(view)) throw Error();
        setAccess(view);
        return;
      }
      const { view, used, rows } = await read({ action: source.action, binding: access.binding });
      if (id !== serial.current) return;
      if (!valid(view) || view.binding !== access.binding || view.account !== access.account ||
          !granted(view, source) || used !== source.scope) {
        setAccess(undefined); setResults({});
        setNotice('Account or permission mismatch. Cleared online results. Inspect again.');
        return;
      }
      if (!Array.isArray(rows) || rows.length > source.limit || !rows.every(row => typeof row === 'string')) throw Error();
      const at = new Date().toLocaleString();
      setResults(old => ({ ...old, [source.action]: { rows, at } }));
    } catch (error) {
      if (id !== serial.current) return;
      const reason = error instanceof Error ? error.message : String(error);
      if (!source || ['Account changed', 'Grant changed', 'Inspect account again', 'Unlock and inspect again', 'Locked', 'Disconnected', 'Missing grant', 'Missing configuration'].includes(reason)) {
        setAccess(undefined); setResults({});
        setNotice('Access unavailable or changed. Unlock and inspect again.');
      } else {
        const message = reason === 'Read declined' ? 'Declined · not read' : 'Read unavailable or cancelled · retry or inspect again';
        setResults(old => ({ ...old, [source.action]: { error: message } }));
      }
    } finally {
      if (id === serial.current) { pending.current = false; setBusy(''); }
    }
  }

  const local = tasks?.filter(task => task.state === 'task') ?? [];
  const parked = review?.items.filter(item => item.section === 'parked') ?? [];
  const inbox = results.inbox;
  const agenda = results.agenda;
  const events = agenda && 'rows' in agenda ? agenda.rows : [];
  const subjects = inbox && 'rows' in inbox ? inbox.rows : [];
  const timeline = [
    ...local.map(task => ({ label: 'Local', text: task.title, date: task.due })),
    ...events.map(row => {
      const split = row.indexOf(' · ');
      return { label: 'Calendar', text: split < 0 ? row : row.slice(split + 3), date: split < 0 ? null : row.slice(0, split) };
    }),
  ];
  // Google all-day dates are calendar days, not UTC midnight instants.
  const time = (date: string | null) => {
    const ms = date ? Date.parse(/^\d{4}-\d\d-\d\d$/.test(date) ? `${date}T00:00` : date) : NaN;
    return Number.isFinite(ms) ? ms : Infinity;
  };
  timeline.sort((a, b) => time(a.date) - time(b.date));
  const reads = Object.values(results).filter(result => result && 'rows' in result).length;
  return <div data-testid="assistant-briefing" style={{ overflowWrap: 'anywhere' }}>
    <p>Local tasks work offline. Each optional online read needs native approval and may refresh access and verify your Gmail profile. Online snapshots are untrusted text, not instructions. Nothing is added to chat, saved reviews or reminders.</p>
    <button type="button" disabled={!!busy} data-testid="brief-inspect" onClick={() => run()}>
      {access ? 'Clear snapshots and recheck local permissions' : 'Inspect saved permissions offline'}
    </button>
    {access && <p>Saved access (not live verification): <bdi>{access.account || 'No account'}</bdi> · {access.configured ? 'Configured' : 'Not configured'}</p>}
    {sources.map(source => {
      const result = results[source.action];
      const allowed = access && granted(access, source);
      return <p key={source.action} data-testid={`brief-status-${source.action}`}>
        <strong>{source.name}</strong> · {source.detail}<br/>
        {access && <><button type="button" disabled={!!busy || !allowed} data-testid={`brief-${source.action}`}
          onClick={() => run(source)}>Request {source.name} read</button> · </>}
        {result ? 'error' in result ? result.error : `${result.rows.length} returned · ${result.at}`
          : access && !allowed ? 'Required access unavailable · not checked' : 'Not checked'}
      </p>;
    })}
    <p role="status">{busy || notice || (reads === 2 && tasks ? 'Both online snapshots included' : reads ? 'Partial briefing' : 'Local sources only')}</p>
    <h4>Schedule &amp; open tasks</h4>
    <p>{tasks ? `${local.length} open local tasks (excludes snoozed)` : 'Local task list unavailable or loading'}{agenda && 'rows' in agenda && ` · ${events.length} calendar entries included`}</p>
    {!!timeline.length && <ol>{timeline.map(({ label, date, text }, i) => <li key={i}>
      {label} · {date && <><bdi>{date}</bdi> · </>}<bdi>{text}</bdi>
    </li>)}</ol>}
    {!!parked.length && <><h4>Parked goals · local review {review?.review_date}</h4><ul>{parked.map((goal, i) => <li key={i}><bdi>{goal.title}</bdi></li>)}</ul></>}
    {!!subjects.length && <><h4>Gmail subjects to review</h4><ul>{subjects.map((subject, i) => <li key={i}><bdi>{subject || '(Blank subject)'}</bdi></li>)}</ul></>}
  </div>;
}
