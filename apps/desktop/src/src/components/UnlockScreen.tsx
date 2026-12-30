import { invoke } from '@tauri-apps/api/core';
import { useState, useCallback, useEffect, useRef } from 'react';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { tauriApi, type VaultInfo } from '../lib/tauri';
import { UnoEye } from './UnoEye';

interface UnlockScreenProps {
  onWindowsSetupFailure?: () => void;
  onFirstUnlock?: UnlockScreenProps['onUnlock'];
  onUnlock: (vaultId: string, vaultRoot: string, storageKind?: VaultInfo['storage_kind']) => void;
}

/** Interactive production lifecycle. No dev bypass, media scan, download or migration. */
export function UnlockScreen({ onUnlock, onFirstUnlock, onWindowsSetupFailure }: UnlockScreenProps) {
  const [info, setInfo] = useState<VaultInfo | null>(null);
  const [password, setPassword] = useState('');
  const [confirmation, setConfirmation] = useState('');
  const [phrase, setPhrase] = useState('');
  const [recoveryKey, setRecoveryKey] = useState('');
  const [restoring, setRestoring] = useState(false);
  const [backupPath, setBackupPath] = useState('');
  const [retireOriginal, setRetireOriginal] = useState(false);
  const [recovering, setRecovering] = useState(false);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [loading, setLoading] = useState(false);
  const [enrollWindows, setEnrollWindows] = useState(false);
  const [windowsSeal, setWindowsSeal] = useState(false);
  const [windowsRecovery, setWindowsRecovery] = useState(false);
  const [windowsUnlocking, setWindowsUnlocking] = useState(false);
  const busy = useRef(false);
  const active = useRef(true);
  const infoRef = useRef(info);
  const autoUnlockTried = useRef(false);
  const unlockGeneration = useRef(0);
  const completed = useRef(false);
  const isCurrentGeneration = useCallback((generation: number) =>
    active.current && unlockGeneration.current === generation && !completed.current, []);
  infoRef.current = info;

  // Every path captures its vault and generation before awaiting. Completion
  // consumes that generation before calling App, even if App has not unmounted.
  const finishUnlock = useCallback((current: VaultInfo, id: string, generation: number, first = false) => {
    if (!isCurrentGeneration(generation)) return;
    completed.current = true;
    unlockGeneration.current += 1;
    busy.current = false;
    setLoading(false); setWindowsUnlocking(false);
    setPassword(''); setConfirmation(''); setPhrase(''); setRecoveryKey('');
    const complete = first && onFirstUnlock ? onFirstUnlock : onUnlock;
    complete(id, current.vault_root, current.storage_kind);
  }, [onUnlock, onFirstUnlock, isCurrentGeneration]);

  // Windows-sealed unlock (2026-11-05, owner ask: smooth open): when a
  // session seal is present for THIS vault root, the app auto-unlocks on
  // launch — no password typing — and falls back silently to the normal
  // screen if the seal does not verify. The manual Lock button keeps its
  // meaning: a locked-by-user vault needs one click to reopen, not silence.
  const checkWindowsSeal = useCallback(async (next: VaultInfo, generation: number) => {
    const isCurrent = () => isCurrentGeneration(generation);
    if (!isCurrent() || !next.detected || !next.vault_root) return;
    if (next.storage_kind === 'local' && (next.local_vault_state === 'new' || next.local_vault_state === 'interrupted')) return;
    try {
      const status = await tauriApi.windowsUnlockStatus(next.vault_root);
      if (!isCurrent()) return;
      setWindowsRecovery(status.recovery_seal);
      if (!status.session_seal) { setWindowsSeal(false); return; }
      setWindowsSeal(true);
      // Silent attempt ONLY on the first app launch of this process: after a
      // manual Lock the button keeps its meaning (one click, not silence).
      const launchTicket = await tauriApi.consumeLaunchAutoUnlock(next.vault_root).catch(() => null);
      // Eligibility can arrive after Lock, unmount or an explicit unlock.
      if (!isCurrent() || typeof launchTicket !== 'string' || autoUnlockTried.current) return;
      autoUnlockTried.current = true;
      busy.current = true; setWindowsUnlocking(true);
      const result = await tauriApi.unlockVaultWindowsAuto(next.vault_root, launchTicket);
      if (!isCurrent()) return;
      setWindowsUnlocking(false);
      if (result.success) {
        setWindowsSeal(false);
        finishUnlock(next, result.vault_id, generation);
      } else {
        // The seal was stale; the backend already removed it.
        setWindowsSeal(false);
        const recoverySeal = await tauriApi.windowsUnlockStatus(next.vault_root).then(s => s.recovery_seal).catch(() => false);
        if (isCurrent()) setWindowsRecovery(recoverySeal);
      }
    } catch (e) {
      if (!isCurrent()) return;
      const status = await tauriApi.windowsUnlockStatus(next.vault_root).catch(() => null);
      if (!isCurrent()) return;
      setWindowsSeal(status?.session_seal ?? false);
      setWindowsRecovery(status?.recovery_seal ?? false);
      setNotice(`Windows unlock unavailable: ${String(e)}`);
    } finally { if (isCurrent()) { busy.current = false; setWindowsUnlocking(false); } }
  }, [finishUnlock, isCurrentGeneration]);

  const detect = useCallback(async (skipWindows = false, existingGeneration?: number) => {
    if (busy.current || completed.current) return;
    const generation = existingGeneration ?? ++unlockGeneration.current;
    const isCurrent = () => isCurrentGeneration(generation);
    if (!isCurrent()) return;
    busy.current = true; setLoading(true); setError('');
    try {
      const next = await tauriApi.detectVault();
      if (!isCurrent()) return;
      setEnrollWindows(false);
      setInfo(next);
      if (!next.detected) {
        setError(next.validation_failures.map(f => `${f.code}: ${f.message}`).join('\n') || 'The explicitly selected legacy vault is unavailable. Restart without --vault-root to use local storage.');
        return;
      }
      if (!skipWindows) void checkWindowsSeal(next, generation);
    } catch (e) {
      if (isCurrent()) { setInfo(null); setError(`Cannot open vault storage: ${String(e)}. Existing files have not been replaced.`); }
    } finally { if (isCurrent()) { busy.current = false; setLoading(false); } }
  }, [checkWindowsSeal, isCurrentGeneration]);

  const oneClickWindowsUnlock = useCallback(async () => {
    const current = infoRef.current;
    if (busy.current || windowsUnlocking || completed.current || !current?.vault_root) return;
    const generation = ++unlockGeneration.current;
    const isCurrent = () => isCurrentGeneration(generation);
    autoUnlockTried.current = true;
    busy.current = true; setWindowsUnlocking(true); setError('');
    try {
      const result = await tauriApi.unlockVaultWindows(current.vault_root);
      if (!isCurrent()) return;
      if (!result.success) throw new Error(result.error || 'Windows unlock failed');
      setWindowsSeal(false);
      finishUnlock(current, result.vault_id, generation);
    } catch (e) {
      if (!isCurrent()) return;
      setError(String(e));
      const seal = await tauriApi.windowsUnlockStatus(current.vault_root).then(s => s.session_seal).catch(() => false);
      if (isCurrent()) setWindowsSeal(seal);
    } finally { if (isCurrent()) { busy.current = false; setWindowsUnlocking(false); } }
  }, [windowsUnlocking, finishUnlock, isCurrentGeneration]);

  const oneClickWindowsRecovery = useCallback(async () => {
    const current = infoRef.current;
    if (busy.current || windowsUnlocking || completed.current || !current?.vault_root) return;
    const generation = ++unlockGeneration.current;
    const isCurrent = () => isCurrentGeneration(generation);
    autoUnlockTried.current = true;
    busy.current = true; setWindowsUnlocking(true); setError('');
    try {
      const result = await tauriApi.unlockVaultWindowsRecovery(current.vault_root);
      if (!isCurrent()) return;
      if (!result.success) throw new Error(result.error || 'Windows-account recovery failed');
      finishUnlock(current, result.vault_id, generation);
    } catch (e) {
      if (isCurrent()) setError(`${String(e)} Try your password or an enrolled recovery phrase. Keep the existing vault intact.`);
    } finally { if (isCurrent()) { busy.current = false; setWindowsUnlocking(false); } }
  }, [windowsUnlocking, finishUnlock, isCurrentGeneration]);

  useEffect(() => {
    active.current = true;
    setWindowsUnlocking(false);
    void detect();
    const unlisteners: UnlistenFn[] = [];
    let disposed = false;
    const attach = (promise: Promise<UnlistenFn>) => { void promise.then(fn => { if (!disposed) unlisteners.push(fn); else fn(); }); };
    attach(listen('unoone-session-locked', () => {
      setEnrollWindows(false);
      // The OS session-lock watcher fired while the unlock screen was up —
      // cancel pending automatic responses; reopening now needs user input.
      unlockGeneration.current += 1; completed.current = false;
      autoUnlockTried.current = true;
      busy.current = false; setLoading(false); setWindowsUnlocking(false);
    }));
    attach(listen('pai-rescan-requested', () => { if (!infoRef.current || infoRef.current.storage_kind !== 'local') void detect(); }));
    attach(listen('pai-disconnected', () => {
      if (!active.current || infoRef.current?.storage_kind === 'local') return;
      unlockGeneration.current += 1; completed.current = false;
      autoUnlockTried.current = true;
      busy.current = false; setLoading(false); setWindowsUnlocking(false);
      setInfo(null); setPassword(''); setPhrase(''); setRecoveryKey('');
      setError('The package folder became unavailable. The vault was locked.');
    }));
    return () => {
      disposed = true; active.current = false;
      unlockGeneration.current += 1; busy.current = false;
      unlisteners.forEach(fn => fn());
    };
  }, [detect]);

  const local = info?.storage_kind === 'local';
  const fresh = local && info.local_vault_state === 'new';
  const interrupted = local && info.local_vault_state === 'interrupted';
  const switchRestore = (next: boolean) => {
    setRestoring(next); setPassword(''); setConfirmation(''); setBackupPath('');
    setRetireOriginal(false); setNotice(''); setError('');
  };
  const restore = async () => {
    if (!fresh || !restoring || busy.current || completed.current || !retireOriginal || !backupPath.trim() || !password) return;
    const generation = ++unlockGeneration.current;
    const isCurrent = () => isCurrentGeneration(generation);
    autoUnlockTried.current = true;
    busy.current = true; setLoading(true); setError(''); setNotice('');
    try {
      const count = await invoke<number>('restore_new_local_vault', { backupPath: backupPath.trim(), password, retireOriginal });
      if (!isCurrent()) return;
      switchRestore(false); setInfo(null);
      busy.current = false;
      await detect(true, generation);
      if (isCurrent()) setNotice(`Restored ${count} authenticated records. Unlock with your original password. Keep the previous installation offline.`);
    } catch (e) {
      if (isCurrent()) setError(`Restore stopped: ${String(e)}. Keep the backup intact and retry detection before continuing.`);
    } finally {
      if (isCurrent()) { busy.current = false; setLoading(false); setPassword(''); setRetireOriginal(false); }
    }
  };
  const submit = async () => {
    const current = infoRef.current;
    if (busy.current || windowsUnlocking || completed.current || !current?.detected) return;
    setError(''); setNotice('');
    if (fresh && !recoveryKey && (password.length < 8 || password !== confirmation)) {
      setError('Choose a password of at least 8 characters and enter it identically twice.'); return;
    }
    const generation = ++unlockGeneration.current;
    const isCurrent = () => isCurrentGeneration(generation);
    autoUnlockTried.current = true;
    busy.current = true; setLoading(true);
    try {
      if (interrupted) {
        await tauriApi.resumeLocalVault(password);
        if (!isCurrent()) return;
        setPassword('');
        busy.current = false;
        await detect(true, generation);
        if (isCurrent()) setNotice('Creation recovered. Unlock with the original password. If the recovery key was never displayed, keep your password safe; no new recovery key was issued.');
      } else if (fresh && !recoveryKey) {
        const result = await tauriApi.setupVault(password, null, current.vault_root);
        if (!isCurrent()) return;
        if (!result.success) throw new Error(result.error || 'Creation failed');
        if (!result.recovery_key?.trim()) {
          // Creation succeeded. Never invite a second setup over the same files.
          setInfo(null); setPassword(''); setConfirmation('');
          setError('Vault created but no recovery words were returned. Keep your password safe. Retry detection, then unlock and check Settings → Recovery phrase.');
          return;
        }
        setRecoveryKey(result.recovery_key); setConfirmation('');
      } else {
        const result = recovering
          ? await tauriApi.recoverLocalVault(phrase, current.vault_root)
          : await tauriApi.unlockVault(password, current.vault_root);
        if (!isCurrent()) return;
        if (!result.success) throw new Error(result.error || 'Unlock failed');
        if (enrollWindows && local && !recovering && !windowsSeal && password) {
          try {
            const enrollment = await tauriApi.enableWindowsUnlock(password);
            if (!isCurrent()) return;
            if (!enrollment.success) onWindowsSetupFailure?.();
          } catch {
            if (!isCurrent()) return;
            onWindowsSetupFailure?.();
          }
        }
        finishUnlock(current, result.vault_id, generation, fresh && !!recoveryKey);
      }
    } catch (e) { if (isCurrent()) setError(String(e)); }
    finally {
      if (isCurrent()) { busy.current = false; setLoading(false); setPhrase(''); }
    }
  };
  const backup = async (check = false) => {
    if (busy.current || completed.current) return;
    const current = infoRef.current;
    if (!current?.vault_root) return;
    const generation = ++unlockGeneration.current;
    const isCurrent = () => isCurrentGeneration(generation);
    autoUnlockTried.current = true;
    busy.current = true; setLoading(true); setError('');
    setNotice('');
    try { const path = check ? await tauriApi.backupLocalVault(current.vault_root, password) : await tauriApi.backupLocalVault(current.vault_root); if (isCurrent()) setNotice(`Encrypted backup saved to ${path}.${check ? ' A separate temporary copy opened with your password and its records were checked. This sealed folder can be restored on a new local installation.' : ' This untested copy cannot be imported. Use Back up and test password for a restorable backup.'} This is a same-device safety copy, not protection against disk loss. Copy it to your own secure backup storage. Restore/import is not automated; never run this backup as a second replica.`); }
    catch (e) { if (isCurrent()) setError(`Backup failed: ${String(e)}. Keep the original Vault. Do not rely on an untested or incomplete backup.`); }
    finally { if (isCurrent()) { busy.current = false; if (check) setPassword(''); setLoading(false); } }
  };

  const windowsChoice = local && !recovering && !interrupted && !windowsSeal && (
    <label style={{display:'block', margin:'12px 0', lineHeight:1.45}}>
      <input type="checkbox" checked={enrollWindows} disabled={loading}
        aria-label="Enable Windows unlock on launch"
        onChange={event => setEnrollWindows(event.target.checked)} />
      {' '}Unlock with Windows on future launches
      <small style={{display:'block'}}>Optional. Anyone signed in to this Windows account can open this vault. Keep your password for recovery. You can turn this off in Settings.</small>
    </label>
  );
  return <div className="unlock-screen"><div className="unlock-card">
    {/* The launch brand mark is the living eye ('o with o inside') — blinks,
        same identity as the sidebar. */}
    <div style={{ display: 'flex', justifyContent: 'center', marginBottom: 10 }}>
      <UnoEye size={56} mood="idle" trackMouse={false} />
    </div>
    <div className="unlock-logo">
      <h1>{recoveryKey ? 'Save your recovery key' : interrupted ? 'Recover interrupted creation' : fresh && restoring ? 'Restore your vault' : fresh ? 'Create your local vault' : recovering ? 'Recover your local vault' : 'Unlock Vault'}</h1>
      <p>{local ? 'Private encrypted storage on this computer. No removable media or account required.' : 'UnoOne Power — private local storage'}</p>
    </div>
    {info?.detected && <div className="unlock-status connected">{local ? 'Local installation' : 'Desktop package (verified manifest)'} — {info.install_root || info.vault_root}</div>}
    {info?.detected && !recoveryKey && windowsSeal && <div className="unlock-actions">
      <button className="btn btn-secondary" disabled={loading || windowsUnlocking} onClick={() => void oneClickWindowsUnlock()}>
        {windowsUnlocking ? 'Unlocking…' : 'Unlock with Windows — one click'}
      </button>
    </div>}
    {info?.detected && !recoveryKey && !windowsSeal && windowsRecovery && <div className="unlock-actions">
      <button className="btn btn-secondary" disabled={loading || windowsUnlocking} onClick={() => void oneClickWindowsRecovery()}>
        Unlock with this Windows account
      </button>
    </div>}
    {fresh && !recoveryKey && !restoring && <p><strong>Beta · Step 1 of 2</strong> — Use test data. Choose a password, then save your recovery words. This creates storage only; it won’t import an old vault or install a model. Local AI needs a verified model and runtime.</p>}
    {!info?.detected && error && <p>Check that the original storage location is available, then retry detection. Don’t delete or replace existing files.</p>}
    {interrupted && <p>An earlier creation was interrupted. Enter its original password to verify and finish it. An incomplete or malformed attempt will stay untouched for manual recovery; do not delete it or create over it.</p>}
    {fresh && !recoveryKey && <button type="button" className="btn btn-secondary" disabled={loading} onClick={() => switchRestore(!restoring)}>{restoring ? 'Cancel restore' : 'Restore from backup'}</button>}
    {fresh && restoring ? <form onSubmit={e => { e.preventDefault(); void restore(); }}>
      <p>Choose a private local folder saved with “Back up and test password” from a locked local or package vault. This restores the vault here, not models or apps. No existing vault can be replaced.</p>
      <div className="input-group"><label htmlFor="restore-path">Full backup folder path</label>
        <input id="restore-path" autoComplete="off" value={backupPath} disabled={loading} onChange={e => setBackupPath(e.target.value)} /></div>
      <div className="input-group"><label htmlFor="restore-password">Original backup password</label>
        <input id="restore-password" type="password" autoComplete="off" value={password} disabled={loading} onChange={e => setPassword(e.target.value)} /></div>
      <label><input id="restore-confirm" type="checkbox" checked={retireOriginal} disabled={loading} onChange={e => setRetireOriginal(e.target.checked)} /> I will keep the original installation offline and use only this copy.</label>
      <button className="btn btn-primary" type="submit" disabled={loading || !retireOriginal || !backupPath.trim() || !password}>{loading ? 'Verifying backup…' : 'Verify and restore'}</button>
    </form> : recoveryKey ? <>
      <p role="status"><strong>Step 2 of 2</strong> — Write these words down in order and check each one. They unlock this vault and cannot be shown again. Keep them offline, away from your password. Never paste them into Chat.</p>
      <div className="recovery-key-box">{recoveryKey}</div>
      {windowsChoice}
      <button className="btn btn-primary" disabled={loading} onClick={() => void submit()}>I've Saved My Recovery Key</button>
      {error && <button type="button" className="btn btn-secondary" disabled={loading} onClick={() => {
        setRecoveryKey(''); setPassword(''); setInfo(null);
        void detect();
      }}>I saved the words — return to unlock</button>}
    </> : info?.detected && <form onSubmit={e => { e.preventDefault(); void submit(); }}>
      {recovering ? <div className="input-group">
        <label htmlFor="local-recovery">Recovery phrase (24 words)</label>
        <input id="local-recovery" type="password" autoComplete="off" value={phrase} onChange={e => setPhrase(e.target.value)} />
        <p>Recovery opens this session; it does not reset your password or create a new vault.</p>
      </div> : <div className="input-group">
        <label htmlFor="vault-password">{fresh ? 'New password' : 'Password'}</label>
        <input id="vault-password" type="password" aria-describedby={fresh ? 'password-hint' : undefined} autoComplete={fresh ? 'new-password' : 'current-password'} value={password} onChange={e => setPassword(e.target.value)} />
        {fresh && <small id="password-hint">At least 8 characters. Use a unique password you can keep safe.</small>}
      </div>}
      {fresh && <div className="input-group"><label htmlFor="vault-confirm">Confirm password</label><input id="vault-confirm" type="password" autoComplete="new-password" value={confirmation} onChange={e => setConfirmation(e.target.value)} /></div>}
      {!fresh && windowsChoice}
      <div className="unlock-actions"><button type="submit" className="btn btn-primary" disabled={loading}>{loading ? 'Working…' : interrupted ? 'Verify and finish creation' : fresh ? 'Create Vault' : recovering ? 'Unlock with recovery phrase' : 'Unlock'}</button></div>
    </form>}
    {(info?.detected || local) && !fresh && !interrupted && <div className="unlock-actions">
      <button className="btn btn-secondary" disabled={loading} onClick={() => { setEnrollWindows(false); setRecovering(!recovering); setPassword(''); setPhrase(''); setError(''); }}>{recovering ? 'Use password instead' : 'Use recovery phrase'}</button>
    </div>}
    {(info?.detected || local) && !fresh && !interrupted && <div className="unlock-actions">
      <button className="btn btn-secondary" disabled={loading} onClick={() => void backup()}>Create encrypted backup</button>
      {!recovering && <button className="btn btn-secondary" type="button" disabled={loading || password.length < 8} onClick={() => void backup(true)}>Back up and test password</button>}
      {!recovering && <small>Enter your password above to test a temporary copy and seal the backup for restore on a new installation. This does not replace your Vault.</small>}
    </div>}
    {info?.detected && !fresh && !interrupted && <details className="unlock-help">
      <summary>Lost access or need a backup?</summary>
      <p>Use your enrolled recovery words or a Windows option if shown. If none work, preserve the original files. There is no account reset here.</p>
      <p>An encrypted backup still needs an unlock method. It stays on this device unless you move a copy to secure storage. Restore is not automatic.</p>
    </details>}
    {windowsUnlocking && <p role="status">Unlocking with Windows…</p>}
    {!recoveryKey && <button className="btn btn-ghost" disabled={loading} onClick={() => { switchRestore(false); void detect(); }}>Retry detection</button>}
    {error && <div className="unlock-error" role="alert">{error}</div>}
    {notice && <p role="status">{notice}</p>}
  </div></div>;
}
