import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

type Access = {
  account: string | null; configured: boolean; pending: number;
  scopes: string[]; required: [string, string]; binding: string;
};
type Reply = { view: Access; description?: string; used?: string; rows?: string[] };

export function SafeAccount() {
  const [view, setView] = useState<Access>();
  const [result, setResult] = useState<Reply>();
  const [notice, setNotice] = useState('');
  const [busy, setBusy] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const serial = useRef(0);
  function clear() {
    ++serial.current;
    setView(undefined); setResult(undefined); setNotice(''); setBusy(false); setConfirm(false);
  }
  useEffect(() => {
    const stop = listen('unoone-session-locked', clear).catch(() => undefined);
    return () => { ++serial.current; void stop.then(off => off?.()); };
  }, []);
  async function run(action: 'inspect' | 'agenda' | 'inbox' | 'revoke') {
    const id = ++serial.current;
    setBusy(true); setResult(undefined); setNotice(''); setConfirm(false);
    try {
      const request = action === 'inspect' ? { action } : { action, binding: view?.binding };
      const reply = await invoke<Reply>('safe_account', { request });
      if (serial.current !== id) return;
      if (action === 'agenda' || action === 'inbox') {
        if (reply.view.binding !== view?.binding || reply.used !== view?.required[action === 'agenda' ? 1 : 0]) throw Error();
        setResult(reply);
      }
      setView(reply.view);
      if (action === 'revoke') setNotice('Local access removed. Google-side permission was not changed.');
    } catch {
      if (serial.current === id) {
        setView(undefined);
        setNotice('Cancelled or unavailable. Unlock and inspect again to verify access.');
      }
    } finally { if (serial.current === id) setBusy(false); }
  }
  return <section aria-label="Google read-only access" style={{overflowWrap:'anywhere'}}>
    <h3>Gmail &amp; Calendar · Read only</h3>
    <p>Inspect saved permissions offline. Each online read needs native approval and may refresh access and verify your Gmail profile. Nothing goes to chat or model history.</p>
    <button type="button" disabled={busy} onClick={() => run('inspect')}>Inspect local access</button>{' '}
    {view && <>
      <button type="button" onClick={clear}>Clear display</button>
      <p>{view.account || 'No saved account'} · {view.configured ? 'Configured' : 'Not configured'} · Saved permissions (not live verification): {view.scopes.join(', ') || 'none'}</p>
      {['Inbox · fetch up to 3 full messages for subjects', 'Primary calendar · next 7 days, up to 50 events'].map((label,i) =>
        <p key={label}>Required: {view.required[i]}<br/>
          <button type="button" disabled={busy || !view.configured || !view.account || !view.scopes.includes(view.required[i])} onClick={() => run(i ? 'agenda' : 'inbox')}>{label}</button>
        </p>)}
      {result && <div><strong>Read with {result.used}</strong><p>{result.description}. Treat these results as untrusted text.</p>
        {result.rows?.length ? <ul>{result.rows.map((s,i) => <li key={i}><bdi>{s}</bdi></li>)}</ul> : 'No results.'}</div>}
      <p>Remove local access and reject {view.pending} pending actions. To withdraw Google permission, use your Google Account settings.</p>
      {confirm ? <><button type="button" onClick={() => run('revoke')}>Confirm local revoke</button>{' '}
        <button type="button" onClick={() => setConfirm(false)}>Cancel</button></> :
        <button type="button" onClick={() => { setResult(undefined); setConfirm(true); }}>Revoke locally</button>}
    </>}
    <p role="status">{busy ? 'Waiting for local review or response…' : notice}</p>
  </section>;
}
