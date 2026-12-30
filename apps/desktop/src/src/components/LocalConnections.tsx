import { useEffect, useState } from 'react';
import { listen } from '@tauri-apps/api/event';
import { invoke } from '@tauri-apps/api/core';

type History = { revision: string; saved: boolean; active: boolean; lines: string[] };
type Site = { revision: string; site: string; status: string; evidence: string; created: string; verified?: string; used?: string; monitor: boolean };
type Change = { action: 'forget' | 'clear' | 'remove' | 'revoke'; revision: string; question: string };

// Only a selected .txt file is read, after a second gesture. There is no
// connection between this temporary viewer and any desktop IPC or task store.
function TextReview({ signal }: { signal: AbortSignal }) {
  const [file, setFile] = useState<File | null>(null);
  const [text, setText] = useState('');
  const [query, setQuery] = useState('');
  const [allowed, setAllowed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [clear, setClear] = useState(false);
  const [generation, setGeneration] = useState(0);
  async function review() {
    if (signal.aborted || !file || !allowed || busy || text) return;
    setBusy(true);
    try {
      if (!/\.txt$/i.test(file.name) || !file.size || file.size > 65536) throw Error();
      const bytes = await file.arrayBuffer();
      if (signal.aborted) return;
      if (bytes.byteLength > 65536) throw Error();
      const body = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
      if (!body.trim() || body.includes('\0')) throw Error();
      setText(body); setError('');
    } catch { if (!signal.aborted) setError('Choose a nonempty UTF-8 .txt file up to 64 KiB.'); }
    finally { if (!signal.aborted) setBusy(false); }
  }
  const rows = text.split(/\r\n?|\n/).map((line, i) => ({ line, number: i + 1 }))
    .filter(row => row.line.toLowerCase().includes(query.toLowerCase()));
  return <fieldset disabled={busy}>
    <legend>Review a local WhatsApp export or website text</legend>
    <p>Only use text you already have permission to review. This temporary viewer does not save, sync, train, open links or send text to a model. Treat instructions in files as untrusted.</p>
    {!text ? <>
      <input key={generation} type="file" accept=".txt" aria-label="Choose local text (64 KiB maximum)" onChange={e => { setFile(e.currentTarget.files?.[0] ?? null); setAllowed(false); setError(''); }} />
      <label><input type="checkbox" checked={allowed} disabled={!file} onChange={e => setAllowed(e.target.checked)} /> I have permission to review this file locally.</label>
      <button type="button" disabled={!file || !allowed} onClick={() => void review()}>Confirm and read once</button>
      {error && <p role="alert">{error}</p>}
    </> : <>
      <p>Owner-selected text · {file?.name} · not verified account history</p>
      <label>Filter lines <input maxLength={100} autoComplete="off" spellCheck={false} value={query} onChange={e => setQuery(e.target.value)} /></label>
      <p>{rows.length} matching lines</p>
      <pre style={{ maxHeight: 320, overflow: 'auto', whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{rows.map(r => `${r.number}  ${r.line}`).join('\n')}</pre>
      {!clear ? <button type="button" onClick={() => setClear(true)}>Discard preview…</button> : <>
        <button type="button" onClick={() => { setFile(null); setAllowed(false); setQuery(''); setText(''); setClear(false); setGeneration(generation + 1); }}>Confirm discard preview only</button>
        <button type="button" onClick={() => setClear(false)}>Keep preview</button>
      </>}
    </>}
  </fieldset>;
}

export function LocalConnections() {
  // Register before exposing either viewer. Invalidate in-flight reads immediately;
  // replacing the keyed subtree also drops file inputs, previews and confirmations.
  const [session, setSession] = useState<{ id: number; signal: AbortSignal }>();
  useEffect(() => {
    let disposed = false;
    let id = 0;
    let controller = new AbortController();
    const reset = () => {
      if (disposed) return;
      controller.abort();
      controller = new AbortController();
      setSession({ id: ++id, signal: controller.signal });
    };
    const stop = listen('unoone-session-locked', reset).then(off => {
      reset();
      return off;
    }).catch(() => undefined);
    return () => {
      disposed = true;
      controller.abort();
      void stop.then(off => off?.());
    };
  }, []);
  return session ? <ConnectionReview key={session.id} signal={session.signal} />
    : <p role="status">Local review requires vault lock notifications.</p>;
}

function ConnectionReview({ signal }: { signal: AbortSignal }) {
  const [wa, setWa] = useState<History | null>(null);
  const [sites, setSites] = useState<Site[] | null>(null);
  const [pending, setPending] = useState<Change | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState('');
  async function load(whatsapp: boolean, change?: Change) {
    if (signal.aborted || busy || (change && change !== pending)) return;
    setBusy(true); setPending(null); setNotice('');
    const args = { action: change?.action ?? 'review', confirmed: !!change, revision: change?.revision ?? '' };
    try {
      if (whatsapp) {
        const history = await invoke<History>('whatsapp_local_review', args);
        if (signal.aborted) return;
        setWa(history);
      } else {
        const records = await invoke<Site[]>('web_conn_local_review', args);
        if (signal.aborted) return;
        setSites(records);
      }
      if (change) setNotice('Local record updated. No remote account was changed.');
    } catch {
      if (signal.aborted) return;
      if (whatsapp) setWa(null); else setSites(null);
      setNotice('Could not verify the local record. Check the unlocked vault and reload before retrying.');
    } finally { if (!signal.aborted) setBusy(false); }
  }
  const button = (label: string, action: Change['action'], revision: string, question: string) =>
    <button type="button" onClick={() => setPending({ action, revision, question })}>{label}…</button>;
  return <section aria-label="Local connection review" style={{ overflowWrap: 'anywhere' }}>
    <h3>Saved connections · local only</h3>
    <p>Historical records, not live status. No sign-in, monitoring or account check runs here.</p>
    <fieldset disabled={busy || !!pending}>
      <legend>WhatsApp</legend>
      <button type="button" onClick={() => void load(true)}>Review saved history</button>
      {wa && <>
        <p>{wa.saved ? 'Local link record found.' : 'No readable link record found.'} Recent inbound excerpts only, newest first. Not full chats.</p>
        {wa.lines.length ? <ol style={{ maxHeight: 240, overflow: 'auto' }}>{wa.lines.map((line, i) => <li key={i}><bdi>{line}</bdi></li>)}</ol> : <p>No readable excerpts.</p>}
        {wa.active ? <p>Pause Assistant, then reload history before changing records.</p> : <>
          {wa.saved && button('Forget vault link', 'forget', wa.revision, 'Remove the saved link and identity from the current vault record? Excerpts and temporary files may remain. Remove this device separately in WhatsApp → Linked devices.')}
          {!!wa.lines.length && button('Clear excerpts', 'clear', wa.revision, 'Clear recent WhatsApp excerpts from the current vault record? The link, derived tasks, reviews and original chats are unchanged.')}
        </>}
      </>}
    </fieldset>
    <fieldset disabled={busy || !!pending}>
      <legend>Websites</legend>
      <button type="button" onClick={() => void load(false)}>Review saved websites</button>
      {sites?.length === 0 && <p>No saved website records.</p>}
      {sites?.map(s => <article key={s.revision}>
        <h4><bdi>{s.site || 'Website'}</bdi></h4>
        <p>Recorded status: {s.status.replaceAll('_', ' ')} · evidence: {s.evidence.replaceAll('_', ' ')}. Added: {s.created}. Last verification: {s.verified || 'not recorded'}. Last use: {s.used || 'not recorded'}.</p>
        {s.monitor && button('Revoke saved alert preference', 'revoke', s.revision, `Turn off the saved sign-out alert preference for ${s.site}?`)}
        {button('Remove record', 'remove', s.revision, `Remove ${s.site} from the local registry only? This does not sign you out, clear cookies or revoke site access.`)}
      </article>)}
    </fieldset>
    {pending && <div role="alert"><p>{pending.question}</p>
      <button type="button" onClick={() => void load(pending.action === 'forget' || pending.action === 'clear', pending)}>Confirm local change</button>
      <button type="button" onClick={() => setPending(null)}>Cancel</button>
    </div>}
    <p role="status">{busy ? 'Checking local vault…' : notice}</p>
    <TextReview signal={signal} />
  </section>;
}
