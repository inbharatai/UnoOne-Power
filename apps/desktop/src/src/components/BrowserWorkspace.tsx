import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { WebviewWindow } from '@tauri-apps/api/webviewWindow';
import { tauriApi, type BrowserAction } from '../lib/tauri';
import { closeBrowserDock, ensureBrowserWorkspaceWindow, BROWSER_WORKSPACE_LABEL as WEBVIEW_LABEL } from '../lib/browserWorkspaceWindow';

type Step = { kind: 'next' | 'submit' | 'upload'; file?: {selection:string; name:string; text:string}; target: string; result_url: string; result_id: string; result_text: string };
type Review = { sha?:string; nonce: string; digest: string; source: string; destination: string; label: string;
  fields: {name: string; type: string; value: string}[]; goal: Step };
const emptyStep: Step = { kind: 'next', target: '', result_url: '', result_id: '', result_text: '' };
const reviewStep = <T,>(request: object) => invoke<T>('browser_review_step', {request});

export function BrowserWorkspace() {
  const [url, setUrl] = useState('');
  const [sessionActive, setSessionActive] = useState(false);
  const statusVersion = useRef(0);
  const [error, setError] = useState('');
  const [lastResult, setLastResult] = useState('');
  const [selector, setSelector] = useState('body');
  const [formSelector, setFormSelector] = useState('input[name="q"]');
  const [formValue, setFormValue] = useState('UnoOne');
  const [working, setBusy] = useState(false);
  const [step, setStep] = useState<Step>(emptyStep);
  const picker = useRef<HTMLInputElement>(null);
  const chosen = useRef<File | null>(null);
  const boundFile = useRef<File | null>(null);
  const clearPicker = () => {
    chosen.current = boundFile.current = null;
    if (picker.current) picker.current.value = '';
  };
  const snapshot = async (file:File) => {
    if (file.size<1 || file.size>4096 || file.type!=='text/plain' || file.webkitRelativePath || !/^[A-Za-z][A-Za-z0-9_-]{0,63}\.txt$/.test(file.name)) throw new Error('Choose one 1–4096 byte plain .txt file with a simple name.');
    const bytes = new Uint8Array(await file.arrayBuffer());
    if (bytes.length!==file.size || bytes.some(b=>!(b>=32 && b<=126 || b===9 || b===10 || b===13))) throw new Error('Only printable ASCII text, tabs and line breaks are supported.');
    const text=String.fromCharCode(...bytes);
    if (!text.trim() || chosen.current!==file || picker.current?.files?.length!==1 || picker.current.files[0]!==file) throw new Error('File empty or changed. Choose again.');
    return text;
  };
  const [review, setReview] = useState<Review | null>(null);
  const busy = working || !!review;

  const cancel = (item: Review) => {
    clearPicker();
    setReview(null);
    void reviewStep({operation: 'cancel', nonce: item.nonce}).catch(() => {});
  };
  useEffect(() => {
    if (!sessionActive) clearPicker();
    if (!review) return;
    if (!sessionActive) { cancel(review); setLastResult('Session unavailable. Review cancelled.'); return; }
    const timer = window.setTimeout(() => {
      cancel(review);
      setLastResult('Review expired. No action requested.');
    }, 60000);
    return () => window.clearTimeout(timer);
  }, [review, sessionActive]);

  const inspectStep = async () => {
    setBusy(true);
    setError('');
    setLastResult('Reading the current page. No action requested.');
    try {
      let goal=step;
      if(step.kind==='upload') {
        const file=chosen.current;
        if (!file) throw new Error('Choose a non-sensitive text file in this panel first.');
        const text=await snapshot(file);
        boundFile.current=file;
        goal={...step,file:{name:file.name,text,selection:crypto.randomUUID()}};
      }
      setReview(await reviewStep<Review>({operation: 'review', goal}));
      setLastResult('Awaiting your decision. Nothing sent.');
    } catch (e) { setOpError(e); setLastResult('Review stopped. No action requested.'); }
    finally { setBusy(false); }
  };

  const approve = async (item: Review) => {
    const {goal, nonce, digest, destination} = item;
    if (!window.confirm(goal.file ? `I trust this destination and confirm ${goal.file.name} contains no sensitive data. Send its reviewed ${goal.file.text.length} bytes once to ${destination}?` : `${goal.kind === 'submit' ? 'Send the listed fields by POST' : 'Navigate'} once to ${destination}?`)) {
      cancel(item);
      setLastResult('Cancelled. No action requested.');
      return;
    }
    setBusy(true);
    setReview(null);
    setError('');
    setLastResult('One request only. Checking the declared result…');
    try {
      if (goal.file) {
        const file=boundFile.current;
        try {
          if (!file || file.name!==goal.file.name || await snapshot(file)!==goal.file.text) throw new Error('File changed.');
        } catch {
          cancel(item);
          setLastResult('Selection changed or unavailable. Nothing sent. Choose again.');
          return;
        }
        clearPicker();
      }
      const r = await reviewStep<{observed: boolean; url: string; element: string; text: string}>({operation: 'approve', goal, nonce, digest});
      if (!r.observed || r.url !== goal.result_url || r.element !== goal.result_id || r.text !== (item.sha ?? goal.result_text)) {
        throw new Error('Missing exact page readback.');
      }
      setLastResult(goal.file ? `Matching SHA-256 acknowledgement from ${r.url}: ${r.text}. Not proof of storage.` : `New page observed: ${r.url}\n#${r.element}: ${JSON.stringify(r.text)}\nPage evidence only, not proof of server processing. Review each next step separately.`);
      setStep(emptyStep);
    } catch (e) {
      setOpError(e);
      setLastResult('Not verified. Check the site manually before another action. No automatic retry.');
    } finally { setBusy(false); }
  };

  useEffect(() => {
    // The dock toolbar can close or detach independently of these controls.
    let active = true;
    const refresh = async () => {
      const version = ++statusVersion.current;
      try {
        const status = await tauriApi.browserSessionStatus();
        if (active && version === statusVersion.current) setSessionActive(status.active && status.window_alive !== false);
      } catch { if (active && version === statusVersion.current) setSessionActive(false); }
    };
    void refresh();
    window.addEventListener('unoone:browser-workspace-changed', refresh);
    window.addEventListener('focus', refresh);
    return () => {
      active = false;
      window.removeEventListener('unoone:browser-workspace-changed', refresh);
      window.removeEventListener('focus', refresh);
    };
  }, []);

  const setOpError = (e: unknown) => {
    const message = e instanceof Error ? e.message : String(e);
    setError(message);
  };

  const injectBridge = async (label: string) => {
    try {
      const bridgeScript = await tauriApi.getBrowserBridgeScript();
      await tauriApi.browserEval(label, bridgeScript);
    } catch (e) {
      // Bridge injection failures are non-fatal; each action also re-injects the bridge.
      console.warn('Bridge re-injection failed:', e);
    }
  };

  const startSession = async (): Promise<boolean> => {
    setError('');
    try {
      const created = await ensureBrowserWorkspaceWindow();
      if (!created) {
        throw new Error('The browser workspace window did not open');
      }
      ++statusVersion.current;
      setSessionActive(true);
      const status = await tauriApi.browserSessionStatus();
      if (status.window_label) void injectBridge(status.window_label);
      return true;
    } catch (e) {
      setOpError(e);
      return false;
    }
  };

  const stopSession = async () => {
    setError('');
    try {
      await closeBrowserDock();
      await tauriApi.stopBrowserSession();
      const webview = await WebviewWindow.getByLabel(WEBVIEW_LABEL);
      if (webview) {
        await webview.close();
      }
    } catch (e) {
      setOpError(e);
    } finally {
      ++statusVersion.current;
      setSessionActive(false);
    }
  };

  /**
   * Execute a typed action. The backend runs it against the live webview and
   * reports what actually happened. Never turn a refusal into a blanket retry.
   */
  const runAction = async (action: BrowserAction) => {
    setError('');
    setBusy(true);
    try {
      const result = await tauriApi.executeBrowserAction(action, false);
      const lines = [
        result.success ? `OK (verified=${result.verified})` : `FAILED: ${result.error}`,
        result.current_url ? `url: ${result.current_url}` : '',
        result.current_title ? `title: ${result.current_title}` : '',
        result.screenshot_path
          ? `screenshot: ${result.screenshot_path}\nsha256: ${result.screenshot_sha256}`
          : '',
        typeof result.data === 'object' && result.data !== null
          ? JSON.stringify(result.data, null, 2)
          : '',
      ].filter(Boolean);
      setLastResult(lines.join('\n'));
      if (!result.success) {
        setError(result.error || 'Action failed');
      }
    } catch (e) {
      setOpError(e);
    } finally {
      setBusy(false);
    }
  };

  const navigate = async () => {
    // Live-caught 2026-09-12 (defect #18): typing a URL and pressing Navigate
    // without a session showed a developer-facing "Call browser_start_session
    // first" failure. A user should never need to know sessions exist — start
    // one automatically, then navigate, then show the page in front.
    const ready = await startSession();
    if (!ready) {
      setError('Could not open the browser window — see the error above.');
      return;
    }
    await runAction({ type: 'Navigate', url: url.trim() });
  };

  const extractText = async () => {
    await runAction({ type: 'ExtractElementText', selector });
  };

  const extractPageText = async () => {
    await runAction({ type: 'ExtractPageText' });
  };

  const getPageInfo = async () => {
    await runAction({ type: 'GetPageInfo' });
  };

  const scrollDown = async () => {
    await runAction({ type: 'Scroll', direction: 'Down', amount: 400 });
  };

  const clickSelector = async () => {
    await runAction({ type: 'Click', selector });
  };

  const fillForm = async () => {
    await runAction({
      type: 'FillForm',
      fields: [{ selector: formSelector, value: formValue }],
    });
  };

  const screenshot = async () => {
    await runAction({ type: 'Screenshot' });
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%' }}>
      <div className="main-header">
        <h2>Browser Workspace</h2>
        <div className="main-header-actions">
          <span className={`hw-badge ${sessionActive ? 'available' : 'unavailable'}`}>
            {sessionActive ? 'Session Active' : 'Session Inactive'}
          </span>
        </div>
      </div>

      <div
        className="main-body"
        style={{ display: 'flex', flexDirection: 'column', gap: '16px', padding: '16px' }}
      >
        {error && (
          <div
            style={{
              padding: '8px 12px',
              background: 'rgba(239,68,68,0.1)',
              border: '1px solid rgba(239,68,68,0.3)',
              borderRadius: 'var(--radius-sm)',
              fontSize: '13px',
              color: 'var(--danger)',
            }}
          >
            {error}
          </div>
        )}

        <div style={{ display: 'flex', gap: '8px', alignItems: 'center', flexWrap: 'wrap' }}>
          <input
            type="text"
            aria-label="New website address"
            value={url}
            onChange={e => setUrl(e.target.value)}
            placeholder="Enter a new address (https://…)"
            style={{ flex: 1 }}
            disabled={busy}
          />
          <button className="btn btn-primary" onClick={navigate} disabled={busy || !url.trim()}>
            Navigate
          </button>
          {sessionActive && <button className="btn btn-secondary" onClick={startSession} disabled={busy}>Show browser</button>}
          {!sessionActive ? (
            <button className="btn btn-success" onClick={startSession} disabled={busy}>
              Start Session
            </button>
          ) : (
            <button className="btn btn-danger" onClick={stopSession} disabled={busy}>
              Stop Session
            </button>
          )}
          <button
            className="btn btn-secondary"
            onClick={() => void runAction({ type: 'Back' })}
            disabled={!sessionActive || busy}
          >
            Back
          </button>
          <button className="btn btn-secondary" onClick={() => void runAction({ type: 'Forward' })} disabled={!sessionActive || busy}>Forward</button>
          <button
            className="btn btn-secondary"
            onClick={() => void runAction({ type: 'Reload' })}
            disabled={!sessionActive || busy}
          >
            Reload
          </button>
        </div>

        <div style={{display:'flex',flexWrap:'wrap',gap:8}}>
          <button className="btn btn-secondary btn-sm" onClick={extractPageText} disabled={busy}>
            Extract Page Text
          </button>
          <button className="btn btn-secondary btn-sm" onClick={getPageInfo} disabled={busy}>
            Page Info
          </button>
          <button className="btn btn-secondary btn-sm" onClick={scrollDown} disabled={busy}>
            Scroll Down
          </button>
          <button className="btn btn-secondary btn-sm" onClick={screenshot} disabled={busy}>
            Save screenshot
          </button>
        </div>
        <details className="browser-advanced">
          <summary>Review one step · next page or submit</summary>
          <p>Windows · trusted static HTTPS pages only. Use the visible Primary dock tab, not a detached window. One same-origin step per review. Only the initial destination is checked before dispatch. The site may redirect or act immediately. Use simple English text, native text inputs and an unnamed submit button. No scripts, hidden fields or passwords. Do not use for secrets.</p>
          {step.kind==='upload' && <div>
            <p>Requires a build with one approved source and endpoint (otherwise blocked). Leave the site's file input empty. Use only an audited static form with a single .txt slot. No cookies or redirects. The site must return HTTP 200 and X-Received-SHA256. Never choose private data. Cancel cannot recall a sent file.</p>
            <label>Choose here only · one non-sensitive ASCII .txt · 1–4096 bytes
              <input ref={picker} type="file" accept=".txt" disabled={busy || !sessionActive} onDrop={e=>e.preventDefault()} onPaste={e=>e.preventDefault()}
                onChange={e=>{const files=e.currentTarget.files; chosen.current=e.isTrusted && files?.length===1 ? files[0] : null;}}/>
            </label>
          </div>}
          {!review ? <div style={{display:'grid', gap:8}}>
            <label>Action <select value={step.kind} disabled={busy} onChange={e => {clearPicker();setStep({...emptyStep, kind:e.target.value as Step['kind']});}}>
              <option value="next">Follow a link</option>
              <option value="upload">Send one reviewed text file</option>
              <option value="submit">Submit a simple form (POST)</option>
            </select></label>
            {([['target', step.kind === 'next' ? 'Link ID (without #)' : 'Submit button ID (without #)'],
              ['result_url', step.kind==='upload'?'Exact approved upload URL (same HTTPS origin)':'Exact next page URL (same HTTPS origin)'], ['result_id', 'Visible result element ID (without #)'],
              ['result_text', 'Exact expected text on the new page']] as const).filter(([key])=>step.kind!=='upload'||key==='target'||key==='result_url').map(([key, caption]) =>
              <label key={key} style={{display:'grid',gap:4}}>{caption}
                <input disabled={busy} type="text" autoComplete="off" value={step[key]} onChange={e=>setStep({...step,[key]:e.target.value})}/>
              </label>)}
            <button className="btn btn-secondary" disabled={!sessionActive || busy || !step.target.trim() || !step.result_url.trim() || (step.kind!=='upload' && (!step.result_text.trim() || !step.result_id.trim()))}
              onClick={e=>{if (e.isTrusted) void inspectStep();}}>Preview only</button>
          </div> : <div role="region" aria-label="One-time browser review" style={{overflowWrap:'anywhere'}}>
            <p><strong>Review before acting · expires in 60 seconds</strong></p>
            <p>From: {review.source}<br/>Control: #{review.goal.target} {JSON.stringify(review.label)}<br/>
              {review.goal.file ? 'POST (multipart)' : review.goal.kind === 'submit' ? 'POST (URL encoded)' : 'GET'}: {review.destination}</p>
            {review.fields.length > 0 && <pre style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{JSON.stringify(review.fields,null,2)}</pre>}
            {review.goal.file ? <div>
              <strong>{review.goal.file.name} · {review.goal.file.text.length} bytes · text/plain</strong>
              <pre style={{whiteSpace:'pre-wrap',overflowWrap:'anywhere'}}>{JSON.stringify(review.goal.file.text)}</pre>
              Expected receipt SHA-256: {review.sha}
            </div> : <p>Check: {review.goal.result_url}<br/>#{review.goal.result_id} = {JSON.stringify(review.goal.result_text)}</p>}
            <button className="btn btn-secondary" onClick={()=>{cancel(review); setLastResult('Cancelled. Nothing sent.');}}>Cancel</button>
            <button disabled={working || !sessionActive} className="btn btn-primary" onClick={e=>{if(e.isTrusted) void approve(review);}}>
              {review.goal.file ? 'Send this non-sensitive file once' : review.goal.kind === 'submit' ? 'Submit these fields once' : 'Follow this link once'}
            </button>
          </div>}
        </details>
        <details className="browser-advanced">
          <summary>Advanced controls · selectors and form fields</summary>
        <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
          <button className="btn btn-secondary btn-sm" onClick={extractText} disabled={busy}>
            Extract Element Text
          </button>



          <button className="btn btn-secondary btn-sm" onClick={clickSelector} disabled={busy}>
            Click Selector
          </button>
          <button className="btn btn-secondary btn-sm" onClick={fillForm} disabled={busy}>
            Fill Form
          </button>

        </div>

        <div style={{ display: 'flex', gap: '12px', flexWrap: 'wrap' }}>
          <div className="input-group" style={{ flex: 1, minWidth: '200px' }}>
            <label htmlFor="workspace-selector">Selector</label>
            <input
              type="text"
              id="workspace-selector"
              value={selector}
              onChange={e => setSelector(e.target.value)}
              disabled={busy}
            />
          </div>
          <div className="input-group" style={{ flex: 1, minWidth: '200px' }}>
            <label htmlFor="workspace-formSelector">Form selector</label>
            <input
              type="text"
              id="workspace-formSelector"
              value={formSelector}
              onChange={e => setFormSelector(e.target.value)}
              disabled={busy}
            />
          </div>
          <div className="input-group" style={{ flex: 1, minWidth: '200px' }}>
            <label htmlFor="workspace-formValue">Form value</label>
            <input
              type="text"
              id="workspace-formValue"
              value={formValue}
              onChange={e => setFormValue(e.target.value)}
              disabled={busy}
            />
          </div>
        </div>

        </details>
        <div role="region" aria-label="Browser action results" tabIndex={0}
          style={{
            flex: 1,
            minHeight: '120px',
            padding: '12px',
            background: 'var(--bg-secondary)',
            border: '1px solid var(--border)',
            borderRadius: 'var(--radius-md)',
            fontFamily: 'var(--font-mono)',
            fontSize: '12px',
            overflow: 'auto',
            whiteSpace: 'pre-wrap',
            color: 'var(--text-secondary)',
          }}
        >
          {lastResult || 'Action results will appear here…'}
        </div>

        <div
          style={{
            padding: '12px',
            background: 'var(--bg-tertiary)',
            borderRadius: 'var(--radius-md)',
            fontSize: '12px',
            color: 'var(--text-muted)',
          }}
        >
          <p><strong>Controlled browser:</strong> typed actions only — there is no arbitrary-script execution.</p>
          <p><strong>Verification:</strong> results come from the live page; bad selectors fail; risky selector actions are refused. Review supported submissions separately.</p>
          <p><strong>Web session:</strong> logins persist on this machine — every browser window shares the host's WebView2 profile, which survives app restarts. The profile is host-local, not vault-encrypted, and Clear Session clears page storage only (not cookies).</p>
        </div>
      </div>
    </div>
  );
}
