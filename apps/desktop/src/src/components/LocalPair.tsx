import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';

// Show only actionable categories. Never interpolate IPC diagnostics, paths,
// remote URLs, model ids or server output into a persistent startup banner.
export function pairFailure(error: unknown): string {
  const detail = typeof error === 'string' ? error : '';
  if (detail.startsWith('Chat is ready.')) return 'Chat is ready. Private semantic search did not pass its check. Close memory-heavy apps and retry installed files.';
  if (detail.startsWith('Chat health check failed')) return 'Chat health check failed. Unload the model in Models and retry.';
  if (detail.startsWith('Repair cancelled')) return 'Repair cancelled or the selection changed. Recheck the installation.';
  if (detail.startsWith('Not approved.')) return 'Not approved. No download started.';
  if (detail.startsWith('Existing model installation kept')) return 'Existing installation kept. Open Models to check it.';
  if (/^(Another model|Stop the local model)/.test(detail)) return 'Unload chat in Models before retrying.';
  if (/^(Local setup is|Another workload|Chat is busy|Stop setup)/.test(detail)) return 'Local workload in progress. Retry after it finishes.';
  if (/^(Local installation verification|Bundle digest|Bundle file|Model selection)/.test(detail)) return 'Installation check failed. Verify the publisher release or repair the managed pack in Models.';
  if (/^(Signed chat|No eligible signed)/.test(detail)) return 'Chat did not pass admission or startup. Check available memory and the signed release in Models.';
  if (detail.startsWith('Local model setup is blocked')) return 'Downloads blocked: publisher approval or trusted release files unavailable.';
  if (detail.startsWith('Acquisition stopped')) return 'Download stopped. Check free space, an unmetered connection and publisher approval before retrying.';
  return '';
}

/** No paths, device details, approval values or remote endpoints cross this boundary. */
export function LocalPair({onReady, allowSetup = true}: {onReady?: () => void; allowSetup?: boolean} = {}) {
  const [status, setStatus] = useState('');
  const [action, setAction] = useState<'setup' | 'repair' | 'retry' | null>(null);
  const [stopping, setStopping] = useState(false);
  const [permission, setPermission] = useState('');
  const [progress, setProgress] = useState<number>();
  const run = useRef(0);
  useEffect(() => () => { ++run.current; }, []);
  useEffect(() => {
    if (action !== 'setup' || stopping) return;
    let live = true;
    const off = listen<[number,number]>('local-setup-progress', ({payload:[done,total]}) => {
      if (live && total > 0 && done >= 0 && done <= total) setProgress(Math.floor(100 * done / total));
    }).catch(() => undefined);
    return () => { live = false; void off.then(stop => stop?.()); };
  }, [action, stopping]);

  const start = async (kind: 'setup' | 'repair' | 'retry') => {
    const token = ++run.current;
    setProgress(undefined); setAction(kind); setPermission('');
    setStatus(kind === 'repair' ? 'Review the Windows repair confirmation.' : kind === 'retry'
      ? 'Checking installed files and both services locally…'
      : 'Checking this PC. Review the Windows confirmation before downloading.');
    try {
      const result = await invoke<string | null>(kind === 'repair' ? 'repair_managed_pair' :
        kind === 'retry' ? 'resume_managed_pair' : 'begin_local_model_setup');
      if (token !== run.current) return;
      setStatus(result || 'No managed pair is installed. Use setup to review a download.');
      if (result && kind === 'repair') window.dispatchEvent(new Event('unoone:local-pair-detached'));
      if (result && kind !== 'repair') {
        window.dispatchEvent(new Event('unoone:local-pair-ready'));
        onReady?.();
      }
    } catch (error) {
      if (token !== run.current) return;
      // Never echo arbitrary IPC, filesystem, runtime or network diagnostics.
      setStatus(pairFailure(error) || (kind === 'repair'
        ? 'Repair not confirmed. Unload chat, let other work finish and recheck the installation. Only recognized managed packs can be set aside.'
        : 'Setup not confirmed. Check publisher approval, available memory, free space and network in Models. Retry installed files before downloading again.'));
    } finally {
      if (token === run.current) { setAction(null); setProgress(undefined); }
    }
  };
  const revoke = async () => {
    // Do not supersede a pending operation: cancellation may lose to commit.
    const token = run.current;
    setStopping(true); setProgress(undefined); setPermission('Requesting stop and revocation…');
    try {
      await invoke('revoke_local_model_download_policy');
      if (token === run.current) setPermission('Download permission removed. Already committed changes are kept.');
    } catch {
      if (token === run.current) setPermission('Revocation not confirmed. Unlock the same Vault and retry.');
    } finally { if (token === run.current) setStopping(false); }
  };
  const busy = !!action || stopping;
  return <section aria-label="Local chat and search" style={{padding:'8px 12px',display:'flex',alignItems:'center',gap:10,flexWrap:'wrap'}}>
    <button className="btn btn-secondary" disabled={busy} onClick={()=>void start('retry')}>Retry installed pair offline</button>
    {allowSetup && <button className="btn btn-primary" disabled={busy} onClick={()=>void start('setup')}>Set up local chat and search</button>}
    <button className="btn btn-secondary" disabled={stopping} onClick={()=>void revoke()}>{action ? 'Stop and revoke download' : 'Revoke download permission'}</button>
    <button className="btn btn-ghost" disabled={busy} onClick={()=>void start('repair')}>Repair a damaged installation</button>
    <span role="status">{progress == null ? status : `Current file: ${progress}% · Full verification and both self-tests still required.`} {permission}</span>
  </section>;
}
