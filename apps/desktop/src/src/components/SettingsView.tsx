import { SafeAccount } from './SafeAccount';
import { labControls } from '../lib/experimental';
import {changePreference,preference} from '../lib/appearance';
import { useState, useEffect, useRef } from 'react';
import { tauriApi } from '../lib/tauri';
import type { AgentWorkspaceInfo, AppSettings, SecurityLevel } from '../lib/tauri';
import { PersonalAgentPanel } from './PersonalAgentPanel';
import { BrowserWorkspace } from './BrowserWorkspace';
import { AgentRegistryPanel } from './AgentRegistryPanel';

interface SettingsViewProps {
  vaultRoot: string;
  // Called after a successful Auto-Lock save so App.tsx applies the new
  // policy immediately (no remount). Plain callback — no window events.
  onAutoLockChanged?: (minutes: number) => void;
}

export function SettingsView({ vaultRoot, onAutoLockChanged }: SettingsViewProps) {
  const [settings, setSettings] = useState({
    language: preference('language') as string,
    securityLevel: 'STANDARD',
    theme: preference('theme') as string,
    autoLockMinutes: 5,
  });
  const [appVersion, setAppVersion] = useState('v0.1.0');
  // The personal-agent block mounts lazily (only when opened) so merely
  // visiting Settings fires no ledger/provider IPC and keeps Settings light.
  const [personalOpen, setPersonalOpen] = useState(false);
  // Browser-session block mounts lazily (owner direction 2026-10-15: the
  // Browser panel left the sidebar — a chat agent that needs a browser opens
  // its own window automatically; this remains the manual control surface).
  const [browserOpen, setBrowserOpen] = useState(false);
  const [error, setError] = useState('');
  const [execution, setExecution] = useState<{ enabled: boolean; owned_processes: number } | null>(null);
  const [executionBusy, setExecutionBusy] = useState(false);
  const [confirmExecution, setConfirmExecution] = useState(false);
  // P7 — user-granted agent workspace root (full-access lane).
  const [workspace, setWorkspace] = useState<AgentWorkspaceInfo | null>(null);
  const [workspaceInput, setWorkspaceInput] = useState('');
  const [workspaceMsg, setWorkspaceMsg] = useState('');
  const [workspaceBusy, setWorkspaceBusy] = useState(false);
  // P7 — additional granted folders the agent reaches by absolute path.
  const [folderInput, setFolderInput] = useState('');
  const [folderMsg, setFolderMsg] = useState('');
  // Smooth-lock round (2026-11-05, owner ask): "Unlock with Windows" (DPAPI
  // session seal) + recovery-phrase enrollment, both opt-in. Statuses are a
  // fresh read each mount — the backend is the single source of truth.
  type SecurityBusy = 'win' | 'win-off' | 'enroll' | null;
  const [windowsUnlock, setWindowsUnlock] = useState(false);
  const [recoveryEnrolled, setRecoveryEnrolled] = useState(false);
  const [windowsResetAvailable, setWindowsResetAvailable] = useState(false);
  const [requestWindows, setRequestWindows] = useState(false);
  const [winPassword, setWinPassword] = useState('');
  const [enrollPassword, setEnrollPassword] = useState('');
  const [enrolledPhrase, setEnrolledPhrase] = useState<string[] | null>(null);
  // Re-issue path for a vault already enrolled in the header whose words the
  // owner no longer has (the live OWNER case: package vault enrolled at
  // creation, phrase lost). Rotating mints a new usable phrase; the old
  // words stop working.
  const [reIssueMode, setReIssueMode] = useState(false);
  const [securityBusy, setSecurityBusy] = useState<SecurityBusy>(null);
  const [winMsg, setWinMsg] = useState('');
  const [recMsg, setRecMsg] = useState('');
  const [securityError, setSecurityError] = useState('');
  // Wording + universality law (2026-11-05): About must NEVER hardcode a
  // model name — whatever model the user has loaded is the truth. Degraded
  // to a null when nothing is served (honest "not loaded" line).
  const [loadedModelId, setLoadedModelId] = useState<string | null>(null);
  // Change password (2026-11-05): the reset ladder's last rung, delivered.
  const [changeCurrent, setChangeCurrent] = useState('');
  const [changeNew, setChangeNew] = useState('');
  const [changeConfirm, setChangeConfirm] = useState('');
  const [changeBusy, setChangeBusy] = useState(false);
  const [changeMsg, setChangeMsg] = useState('');

  // Load settings and version from backend on mount
  useEffect(() => {
    async function loadSettings() {
      try {
        const [secLevel, backendSettings, version, workspaceInfo, executionStatus, health] = await Promise.all([
          tauriApi.getSecurityLevel(),
          tauriApi.getSettings(vaultRoot).catch(() => null),
          tauriApi.getVersion().catch(() => null),
          tauriApi.getAgentWorkspaceInfo().catch(() => null),
          tauriApi.getExecutionStatus(),
          tauriApi.checkModelHealth().catch(() => null),
        ]);
        setSettings(prev => ({
          ...prev,
          securityLevel: secLevel,
          ...(backendSettings ? {
            maxTokens: backendSettings.max_tokens,
            temperature: backendSettings.temperature,
            autoLockMinutes: backendSettings.auto_lock_minutes,
          } : {}),
        }));
        backendSettingsRef.current = backendSettings;
        setExecution(executionStatus);
        if (version) setAppVersion(version);
        if (workspaceInfo) {
          setWorkspace(workspaceInfo);
          setWorkspaceInput(workspaceInfo.user_granted ?? '');
        }
        if (health && typeof health.model_id === 'string' && health.model_id) {
          // The serving backend reports its verified identity; llama-server on
          // Windows reports the full launch path, so the About line shows the
          // serving file's basename — model-agnostic for any loaded model.
          const raw = health.model_id;
          const base = typeof raw === 'string' ? raw.split(/[\\/]+/).filter(Boolean).pop() : raw;
          setLoadedModelId(base || raw);
        }
      } catch (e) {
        setError(`Failed to load settings: ${e instanceof Error ? e.message : String(e)}`);
      }
    }
    loadSettings();
  }, [vaultRoot]);

  // Security statuses: fresh from the backend on mount / vault change. Both
  // reads degrade to their OFF defaults when unavailable (never block
  // Settings for a stale or locked-state query).
  useEffect(() => {
    let cancelled = false;
    async function loadSecurity() {
      const [winStatus, recStatus] = await Promise.all([
        tauriApi.windowsUnlockStatus(vaultRoot).catch(() => null),
        tauriApi.recoveryStatus().catch(() => null),
      ]);
      if (cancelled) return;
      setWindowsUnlock(winStatus?.session_seal ?? false);
      if (recStatus) {
        setRecoveryEnrolled(recStatus.recovery_enabled);
        setWindowsResetAvailable(recStatus.windows_reset_available);
      }
    }
    loadSecurity();
    return () => { cancelled = true; };
  }, [vaultRoot]);

  // Toggle "Unlock with Windows". OFF is immediate (DPAPI seal erased).
  // ON requires a password confirm — the backend verifies it against the
  // header HMAC and only then seals; a stale seal must never exist.
  const toggleWindowsUnlock = async () => {
    setSecurityBusy('win');
    setWinMsg(''); setRecMsg('');
    setSecurityError('');
    try {
      const result = await tauriApi.enableWindowsUnlock(winPassword);
      if (!result.success) throw new Error(result.error || 'Password did not match');
      setWindowsUnlock(true);
      setRequestWindows(false);
      setWinPassword('');
      setWinMsg('Windows unlock is on — the app now opens without the password while this Windows account is signed in.');
    } catch (e) {
      setSecurityError(`Windows unlock could not be enabled: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setSecurityBusy(null);
    }
  };

  const disableWindowsUnlockNow = async () => {
    setSecurityBusy('win-off');
    setWinMsg(''); setRecMsg('');
    setSecurityError('');
    try {
      await tauriApi.disableWindowsUnlock(vaultRoot);
      setWindowsUnlock(false);
      setWinMsg('Windows unlock is off — every unlock needs your password again.');
    } catch (e) {
      setSecurityError(`Windows unlock could not be disabled: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setSecurityBusy(null);
    }
  };

  // Enroll the recovery phrase NOW (owner has none enrolled). Rotates the
  // vault header generation — the password stays the same. The phrase is
  // shown once and wiped from the screen after the confirm-back.
  const enrollRecoveryFlow = async () => {
    setSecurityBusy('enroll');
    setWinMsg(''); setRecMsg('');
    setSecurityError('');
    try {
      const result = await tauriApi.enrollRecovery(enrollPassword);
      if (!result.success) throw new Error(result.error || 'Password did not match');
      setRecoveryEnrolled(result.phrase.length > 0);
      setReIssueMode(false);
      setEnrolledPhrase(result.phrase);
      setEnrollPassword('');
    } catch (e) {
      setSecurityError(`Recovery enrollment failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setSecurityBusy(null);
    }
  };

  const confirmPhraseSaved = async () => {
    setEnrolledPhrase(null);
    setReIssueMode(false);
    const [recStatus] = await Promise.all([
      tauriApi.recoveryStatus().catch(() => null),
    ]);
    if (recStatus) {
      setRecoveryEnrolled(recStatus.recovery_enabled);
      setWindowsResetAvailable(recStatus.windows_reset_available);
    }
    setRecMsg('Recovery phrase enrolled. It is never shown again — keep the words safe.');
  };

  // Change password (2026-11-05): the backend verifies the current password
  // against the vault header, re-wraps the (unchanged) master key with the
  // new one, and re-seals Unlock-with-Windows — which must be re-armed with
  // the fresh password per the session_seal contract.
  const changePasswordFlow = async () => {
    setChangeMsg(''); setSecurityError('');
    if (changeNew.length < 8) {
      setSecurityError('The new password must be at least 8 characters.');
      return;
    }
    if (changeNew !== changeConfirm) {
      setSecurityError('The two new-password entries do not match.');
      return;
    }
    setChangeBusy(true);
    try {
      await tauriApi.changeVaultPassword(vaultRoot, changeCurrent, changeNew);
      setChangeMsg('Password changed. Use the new password from the next lock onward.');
      setChangeCurrent(''); setChangeNew(''); setChangeConfirm('');
    } catch (e) {
      setSecurityError(`Change password failed: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setChangeBusy(false);
    }
  };

  const changeExecution = async (enabled: boolean) => {
    setExecutionBusy(true);
    setError('');
    try {
      setExecution(await tauriApi.setExecutionPermission(enabled));
      setConfirmExecution(false);
    } catch (e) {
      setError(`Command permission failed: ${String(e)}`);
    } finally {
      setExecutionBusy(false);
    }
  };

  // Grant a new workspace root (validated + audited by the backend) or
  // revoke the grant and return to the default.
  const applyWorkspace = async (root: string | null) => {
    setWorkspaceBusy(true);
    setWorkspaceMsg('');
    try {
      const info = await tauriApi.setAgentWorkspaceRoot(root);
      setWorkspace(info);
      setWorkspaceInput(info.user_granted ?? '');
      setWorkspaceMsg(
        root === null
          ? 'Revoked — the agent builds in its default folder again.'
          : 'Granted — the agent now builds and stores files in this folder.',
      );
    } catch (e) {
      setWorkspaceMsg(`Rejected: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setWorkspaceBusy(false);
    }
  };

  // Grant or revoke one ADDITIONAL folder. The agent's fs tools reach these
  // by absolute path, fenced per folder; grants widen the file surface,
  // never the program allowlist. All validated + audited by the backend.
  const applyAddFolder = async () => {
    setWorkspaceBusy(true);
    setFolderMsg('');
    try {
      const info = await tauriApi.addAgentFolder(folderInput.trim());
      setWorkspace(info);
      setFolderInput('');
      setFolderMsg('Granted — the agent can now read and write inside this folder.');
    } catch (e) {
      setFolderMsg(`Rejected: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setWorkspaceBusy(false);
    }
  };

  const applyRemoveFolder = async (root: string) => {
    setWorkspaceBusy(true);
    setFolderMsg('');
    try {
      const info = await tauriApi.removeAgentFolder(root);
      setWorkspace(info);
      setFolderMsg('Revoked — the agent can no longer reach that folder.');
    } catch (e) {
      setFolderMsg(`Rejected: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setWorkspaceBusy(false);
    }
  };

  const [lockSaveMsg, setLockSaveMsg] = useState('');
  // The authoritative backend AppSettings fetched at load. The lock-preference
  // save composes on top of THIS object (never on UI-local defaults) so the
  // write never clobbers fields the Auto-Lock row does not own.
  const backendSettingsRef = useRef<AppSettings | null>(null);

  // The Auto-Lock row is the only field this view owns end-to-end: it
  // persists to VAULT/config/settings.json (set_settings) IMMEDIATELY on
  // change — previously this select only touched component state, so the choice
  // (including Never) was silently lost on restart and the stored default of
  // 5 minutes kept locking the app. On success the chosen value is reported
  // back through the onAutoLockChanged callback so App.tsx applies it
  // without a remount.
  const applyAutoLock = async (minutes: number) => {
    const base = backendSettingsRef.current;
    const err = (e: unknown) => `Auto-lock save failed: ${e instanceof Error ? e.message : String(e)}`;
    try {
      if (base) {
        await tauriApi.setSettings({ ...base, auto_lock_minutes: minutes }, vaultRoot);
      } else {
        throw new Error('no backend settings loaded yet');
      }
      setLockSaveMsg('saved');
      window.setTimeout(() => setLockSaveMsg(''), 2500);
      onAutoLockChanged?.(minutes);
    } catch (e) {
      setLockSaveMsg(err(e));
    }
  };

  const [appearanceNote,setAppearanceNote]=useState('');
  const handleChange = (key: string, value: string | number | boolean) => {
    if ((key==='theme'||key==='language') && typeof value==='string') {
      setAppearanceNote(changePreference(key,value)?'Saved on this device.':'Changed for this session only.');
    }
    setSettings(prev => ({ ...prev, [key]: value }));
    if (key === 'securityLevel') {
      tauriApi.setSecurityLevel(value as SecurityLevel).catch((err) => {
        console.error('[SettingsView] setSecurityLevel failed:', err);
      });
    }
    if (key === 'autoLockMinutes' && typeof value === 'number') {
      void applyAutoLock(value);
    }
  };

  return (
    <div>
      <div className="main-header">
        <h2>Settings</h2>
      </div>

      <div className="main-body">
        <div className="settings-view">
          {error && (
            <div style={{ padding: '12px 16px', marginBottom: '16px', background: 'var(--error-bg, #3a1c1c)', color: 'var(--error-text, #ff9e9e)', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)', fontSize: '13px' }}>
              ⚠️ {error}
            </div>
          )}
          {/* General */}
          <div className="settings-section">
            <div className="settings-section-header">General</div>
            <div className="settings-section-body">
              <div className="settings-row">
                <div>
                  <div className="settings-row-label">Language</div>
                  <div className="settings-row-desc">Preferred language for local chat replies</div>
                </div>
                <select aria-label="Language for model output"
                  value={settings.language}
                  onChange={e => handleChange('language', e.target.value)}
                >
                  <option value="auto">Follow the conversation</option>
                  <option value="en">English</option>
                  <option value="hi">हिन्दी (Hindi)</option>
                  <option value="bn">বাংলা (Bengali)</option>
                  <option value="ta">தமிழ் (Tamil)</option>
                  <option value="te">తెలుగు (Telugu)</option>
                  <option value="kn">ಕನ್ನಡ (Kannada)</option>
                  <option value="ml">മലയാളം (Malayalam)</option>
                </select>
              </div>
              <div className="settings-row">
                <div>
                  <div className="settings-row-label">Theme</div>
                  <div className="settings-row-desc">Application color theme · <span role="status">{appearanceNote}</span></div>
                </div>
                <select aria-label="Theme"
                  value={settings.theme}
                  onChange={e => handleChange('theme', e.target.value)}
                >
                  <option value="dark">Dark</option>
                  <option value="light">Light</option>
                  <option value="system">System</option>
                </select>
              </div>
              <div className="settings-row">
                <div>
                  <div className="settings-row-label">Auto-Lock Timer{lockSaveMsg ? `  (${lockSaveMsg})` : ''}</div>
                  <div className="settings-row-desc">Lock vault after inactivity — applies to the unattended lock only; an in-flight agent run defers it</div>
                </div>
                <select aria-label="Auto-lock timer"
                  value={settings.autoLockMinutes}
                  onChange={e => handleChange('autoLockMinutes', Number(e.target.value))}
                >
                  <option value={1}>1 minute</option>
                  <option value={5}>5 minutes</option>
                  <option value={15}>15 minutes</option>
                  <option value={30}>30 minutes</option>
                  <option value={0}>Never</option>
                </select>
              </div>
            </div>
          </div>

          {/* Security */}
          <div className="settings-section">
            <div className="settings-section-header">Security</div>
            <div className="settings-section-body">
              <div className="settings-row">
                <div>
                  <div className="settings-row-label">Security Level</div>
                  <div className="settings-row-desc">Controls how aggressively the safety guard filters model output</div>
                </div>
                <select aria-label="Security level"
                  value={settings.securityLevel}
                  onChange={e => handleChange('securityLevel', e.target.value)}
                >
                  <option value="OFF">OFF — No filtering (not recommended)</option>
                  <option value="STANDARD">STANDARD — Balanced safety</option>
                  <option value="RELAXED">RELAXED — Reduced filtering</option>
                </select>
              </div>
              {/* Unlock with Windows (DPAPI session seal, opt-in). */}
              <div className="settings-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: '8px' }}>
                <div style={{ display: 'flex', justifyContent: 'space-between', gap: '12px' }}>
                  <div>
                    <div className="settings-row-label">Unlock with Windows{winMsg ? ` ${winMsg}` : ''}</div>
                    <div className="settings-row-desc">
                      The app opens without typing the password while this Windows account is signed in.
                      Anyone who can unlock this Windows account can open the vault. The Lock button and
                      Windows lock (Win+L) always require you again.
                    </div>
                  </div>
                  <label style={{ display: 'flex', alignItems: 'center', cursor: 'pointer' }}>
                    <input
                      type="checkbox" aria-label="Unlock with Windows"
                      checked={windowsUnlock || requestWindows}
                      disabled={securityBusy !== null}
                      onChange={e => {
                        if (windowsUnlock) { void disableWindowsUnlockNow(); return; }
                        setRequestWindows(e.target.checked);
                        setWinPassword(''); setRecMsg(''); setSecurityError('');
                        setWinMsg(e.target.checked ? '· Confirm your password below to finish' : '');
                        if (e.target.checked) document.getElementById('windows-unlock-password')?.focus();
                      }}
                      style={{ width: '16px', height: '16px' }}
                    />
                  </label>
                </div>
                {!windowsUnlock && (
                  <div className="input-group" style={{ marginTop: '8px' }}>
                    <label htmlFor="windows-unlock-password">Confirm vault password to enable</label>
                    <input
                      id="windows-unlock-password"
                      type="password"
                      autoComplete="current-password"
                      value={winPassword}
                      disabled={securityBusy !== null}
                      onChange={e => setWinPassword(e.target.value)}
                    />
                    <button
                      className="btn btn-primary"
                      disabled={securityBusy !== null || winPassword.length === 0}
                      onClick={() => void toggleWindowsUnlock()}
                    >
                      {securityBusy === 'win' ? 'Sealing…' : 'Enable one-click open'}
                    </button>
                  </div>
                )}
              </div>
              {/* Recovery phrase (opt-in; the owner's vault ships with none). */}
              <div className="settings-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: '8px' }}>
                <div>
                  <div className="settings-row-label">Recovery phrase — {recoveryEnrolled ? 'enrolled' : 'not enrolled'}</div>
                  <div className="settings-row-desc">
                    {recoveryEnrolled
                      ? `If the password is forgotten: unlock with the phrase, or on the lock screen use "Unlock with this Windows account"${windowsResetAvailable ? ' (ready)' : ' after enabling Unlock with Windows, which seals it'}. If you have lost the words, re-issue a replacement — the old phrase stops working.`
                      : 'A 24-word phrase that unlocks the vault if the password is ever forgotten. The password does not change; the vault header is re-sealed.'}
                  </div>
                </div>
                {!enrolledPhrase && recMsg && <p role="status">{recMsg}</p>}
                {enrolledPhrase && <>
                  <p>Write these words down privately. They are not saved in plaintext and will never be shown again on any screen.</p>
                  <div className="recovery-key-box">{enrolledPhrase.join('  ')}</div>
                  <button className="btn btn-primary" onClick={() => void confirmPhraseSaved()}>I've Saved the Words Away</button>
                </>}
                {recoveryEnrolled && !enrolledPhrase && !reIssueMode && (
                  <div className="input-group">
                    <label htmlFor="recovery-reissue">Lost the words? Mint a replacement (the old phrase is retired)</label>
                    <button
                      className="btn btn-secondary"
                      disabled={securityBusy !== null}
                      onClick={() => { setReIssueMode(true); setEnrollPassword(''); setRecMsg(''); setSecurityError(''); }}
                    >
                      Re-issue replacement phrase
                    </button>
                  </div>
                )}
                {(!recoveryEnrolled || reIssueMode) && !enrolledPhrase && (
                  <div className="input-group">
                    <label htmlFor="recovery-enroll-password">{reIssueMode ? 'Confirm vault password to re-issue' : 'Confirm vault password to enroll'}</label>
                    <input
                      id="recovery-enroll-password"
                      type="password"
                      autoComplete="current-password"
                      value={enrollPassword}
                      disabled={securityBusy !== null}
                      onChange={e => setEnrollPassword(e.target.value)}
                    />
                    <button
                      className="btn btn-primary"
                      disabled={securityBusy !== null || enrollPassword.length === 0}
                      onClick={() => void enrollRecoveryFlow()}
                    >
                      {securityBusy === 'enroll' ? 'Enrolling…' : reIssueMode ? 'Re-issue now' : 'Enroll recovery phrase'}
                    </button>
                    {reIssueMode && <button className="btn btn-ghost" disabled={securityBusy !== null} onClick={() => { setReIssueMode(false); setEnrollPassword(''); }}>Cancel</button>}
                  </div>
                )}
              </div>
              {/* Change password (2026-11-05 universality): the lock screen's
                  recovery messaging promised a Settings change-password
                  surface; it exists for real now, on BOTH storage kinds. */}
              <div className="settings-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: '8px' }}>
                <div>
                  <div className="settings-row-label">Change password</div>
                  <div className="settings-row-desc">
                    Rotates the password on this vault. Your recovery phrase stays valid exactly as enrolled. If Unlock with Windows is on, it is re-sealed with the new password automatically.
                  </div>
                </div>
                <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                  <input
                    id="change-current"
                    type="password"
                    autoComplete="current-password"
                    placeholder="Current password"
                    value={changeCurrent}
                    disabled={changeBusy}
                    onChange={e => { setChangeCurrent(e.target.value); setChangeMsg(''); }}
                    style={{ width: '180px' }}
                  />
                  <input
                    id="change-new"
                    type="password"
                    autoComplete="new-password"
                    placeholder="New password (min 8)"
                    value={changeNew}
                    disabled={changeBusy}
                    onChange={e => { setChangeNew(e.target.value); setChangeMsg(''); }}
                    style={{ width: '180px' }}
                  />
                  <input
                    id="change-confirm"
                    type="password"
                    autoComplete="new-password"
                    placeholder="Repeat new password"
                    value={changeConfirm}
                    disabled={changeBusy}
                    onChange={e => { setChangeConfirm(e.target.value); setChangeMsg(''); }}
                    style={{ width: '180px' }}
                  />
                  <button
                    className="btn btn-primary"
                    disabled={changeBusy || !changeCurrent || !changeNew}
                    onClick={() => void changePasswordFlow()}
                  >
                    {changeBusy ? 'Changing…' : 'Change password'}
                  </button>
                </div>
                {changeMsg && <p role="status">{changeMsg}</p>}
              </div>
              {securityError && <div className="unlock-error" role="alert">{securityError}</div>}
            </div>
          </div>

          <div className="settings-section" aria-label="Model settings">
            <div className="settings-section-header">Model</div>
            <div className="settings-section-body">
              <p>Choose and configure the active model in Model Manager. Context, K/V cache, temperature, and response limits are applied to the selected model there.</p>
            </div>
          </div>

          {/* Agent Workspace (P7 — user-granted) */}
          <div className="settings-section">
            <div className="settings-section-header">Agent Workspace</div>
            <div className="settings-section-body">
              <div className="settings-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: '8px' }}>
                <div>
                  <div className="settings-row-label">Build Folder</div>
                  <div className="settings-row-desc">
                    Where the agent builds and stores its files in full-access mode. Grant a host folder
                    (e.g. the Desktop) to have builds stored there; the grant is this-computer-only,
                    recorded in the vault audit trail, and revocable at any time. The vault folder itself can
                    never be granted.
                  </div>
                </div>
                <div style={{ fontSize: '12px', color: 'var(--text-secondary)', fontFamily: 'var(--font-mono)' }}>
                  Effective: {workspace ? workspace.effective_root : '…'}
                  {workspace?.user_granted && ' (user-granted)'}
                </div>
                <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                  <input
                    type="text"
                    placeholder={workspace?.default_root ? 'e.g. a folder on the Desktop' : ''}
                    aria-label="Build folder" value={workspaceInput}
                    onChange={e => { setWorkspaceInput(e.target.value); setWorkspaceMsg(''); }}
                    style={{ width: '340px' }}
                  />
                  <button
                    disabled={workspaceBusy || !workspaceInput.trim()}
                    onClick={() => void applyWorkspace(workspaceInput.trim())}
                  >
                    Grant
                  </button>
                  <button
                    disabled={workspaceBusy || !workspace?.user_granted}
                    onClick={() => void applyWorkspace(null)}
                  >
                    Revoke
                  </button>
                </div>
                {workspaceMsg && (
                  <div style={{ fontSize: '12px', color: 'var(--text-secondary)' }}>{workspaceMsg}</div>
                )}
              </div>
              <div className="settings-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: '8px' }}>
                <div className="settings-row-label">Developer mode: host commands</div>
                <div className="settings-row-desc">
                  {execution?.enabled ? 'Developer mode is ON for this session. ' : 'Developer mode is OFF. '}
                  Programs can read and change files outside granted folders and use the network.
                  Enable only for tasks you trust. Permission ends when you lock UnoOne or close the app. Revoking it stops owned commands and background jobs.
                </div>
                {execution?.enabled ? (
                  <button disabled={executionBusy} onClick={() => void changeExecution(false)}>
                    Revoke command permission
                  </button>
                ) : confirmExecution ? (
                  <div role="group" aria-label="Confirm host command permission">
                    <button disabled={executionBusy} onClick={() => void changeExecution(true)}>Enable Developer mode this session</button>
                    <button disabled={executionBusy} onClick={() => setConfirmExecution(false)}>Cancel</button>
                  </div>
                ) : (
                  <button disabled={executionBusy || execution === null} onClick={() => setConfirmExecution(true)}>Enable Developer mode…</button>
                )}
              </div>
              <div className="settings-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: '8px' }}>
                <div>
                  <div className="settings-row-label">Additional Granted Folders</div>
                  <div className="settings-row-desc">
                    Extra folders the agent may read and write (reached by absolute path, fenced per
                    folder, audited on every grant and revocation). Grant e.g. the Desktop or a folder
                    on a second drive — never the vault folder itself, and never a whole drive.
                  </div>
                </div>
                {(workspace?.folders.length ?? 0) > 0 && (
                  <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
                    {workspace?.folders.map((folder) => (
                      <div
                        key={folder.root}
                        style={{
                          display: 'flex',
                          alignItems: 'center',
                          gap: '8px',
                          fontSize: '12px',
                          fontFamily: 'var(--font-mono)',
                        }}
                      >
                        <span style={{ flex: 1, wordBreak: 'break-all' }}>
                          {folder.root}
                          {!folder.exists && (
                            <span title="the folder no longer exists — the grant is not honored"> ⚠ missing</span>
                          )}
                        </span>
                        <button
                          disabled={workspaceBusy}
                          onClick={() => void applyRemoveFolder(folder.root)}
                        >
                          Revoke
                        </button>
                      </div>
                    ))}
                  </div>
                )}
                <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
                  <input
                    type="text"
                    placeholder="e.g. a folder on the Desktop"
                    aria-label="Additional folder" value={folderInput}
                    onChange={e => { setFolderInput(e.target.value); setFolderMsg(''); }}
                    style={{ width: '340px' }}
                  />
                  <button
                    disabled={workspaceBusy || !folderInput.trim()}
                    onClick={() => void applyAddFolder()}
                  >
                    Grant Folder
                  </button>
                </div>
                {folderMsg && (
                  <div style={{ fontSize: '12px', color: 'var(--text-secondary)' }}>{folderMsg}</div>
                )}
              </div>
            </div>
          </div>

          {/* Agent registry (Factory Phase-1, 2026-11-12): the owner surface
              for named sub-agents — list, save, remove. Same backend
              validation as the model side; agent-authored saves appear here
              tagged "saved by agent". */}
          <AgentRegistryPanel />

          {/* Personal agent home (owner directive, 2026-10-13): the personal
              agent is not a separate screen — commands ("review my email") run
              inside Chat. The ledger, Google connectors and device sync remain
              reachable here in one collapsed block; nothing else changed. */}
          <div className="settings-section">
            <details className="settings-details" data-personal-details onToggle={e => setPersonalOpen((e.target as HTMLDetailsElement).open)}>
              <summary style={{ cursor: 'pointer', fontWeight: 600, padding: '10px 0' }}>
                {labControls ? 'Connectors and personal agent' : 'Personal agent and accounts'}
              </summary>
              {personalOpen && <><PersonalAgentPanel />{!labControls && <SafeAccount />}</>}
            </details>
          </div>

          {/* Browser session (owner direction 2026-10-15): demoted from the
              sidebar. The chat agent opens its own workspace window when a
              task needs it; this block is the manual control surface. */}
          <div className="settings-section">
            <details onToggle={e => setBrowserOpen((e.target as HTMLDetailsElement).open)}>
              <summary style={{ cursor: 'pointer', fontWeight: 600, padding: '10px 0' }}>
                Browser session (manual control)
              </summary>
              {browserOpen && (
                <>
                  <p style={{ fontSize: '13px', color: 'var(--text-secondary)', margin: '4px 0 10px' }}>
                    The chat agent opens a browser window automatically when a task
                    needs one — you do not need to manage it. This panel is only for
                    starting, steering or stopping a browsing session by hand.
                  </p>
                  <BrowserWorkspace />
                </>
              )}
            </details>
          </div>

          {/* About */}
          <div className="settings-section">
            <div className="settings-section-header">About</div>
            <div className="settings-section-body">
              <div style={{ fontSize: '13px', color: 'var(--text-secondary)', lineHeight: 1.6 }}>
                <p><strong>UnoOne Power</strong> {appVersion}</p>
                <p>Private AI Desktop Workstation</p>
                <p style={{ marginTop: '8px' }}>Model: {loadedModelId ?? 'not loaded — load a model in Model Manager'}</p>
                <p>Runtime: llama.cpp</p>
                <p>Encryption: Argon2id + XChaCha20-Poly1305</p>
                <p>Vault: encrypted local storage, on this machine</p>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
