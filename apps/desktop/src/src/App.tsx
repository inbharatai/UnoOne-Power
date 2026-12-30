import { invoke } from '@tauri-apps/api/core';
import { LocalPair, pairFailure } from './components/LocalPair';
import { useState, useEffect, useCallback, useRef, Component, lazy, Suspense, type ReactNode } from 'react';
import { UnlockScreen } from './components/UnlockScreen';
import { GettingStarted } from './components/GettingStarted';
import { Sidebar, type ViewId } from './components/Sidebar';
import { CloudReview } from './components/CloudReview';
import { BrowserDock } from './components/BrowserDock';
import { ChatView } from './components/ChatView';
const MemoryExplorer = lazy(() => import('./components/MemoryExplorer').then(m => ({ default: m.MemoryExplorer })));
const VaultView = lazy(() => import('./components/VaultView').then(m => ({ default: m.VaultView })));
const SettingsView = lazy(() => import('./components/SettingsView').then(m => ({ default: m.SettingsView })));
const HardwareProfile = lazy(() => import('./components/HardwareProfile').then(m => ({ default: m.HardwareProfile })));
const ModelManager = lazy(() => import('./components/ModelManager').then(m => ({ default: m.ModelManager })));
const BrowserWorkspace = lazy(() => import('./components/BrowserWorkspace').then(m => ({ default: m.BrowserWorkspace })));
const CapabilityProfile = lazy(() => import('./components/CapabilityProfile').then(m => ({ default: m.CapabilityProfile })));
const AccessibilityView = lazy(() => import('./components/AccessibilityView').then(m => ({ default: m.AccessibilityView })));
const KnowledgeView = lazy(() => import('./components/KnowledgeView').then(m => ({ default: m.KnowledgeView })));
const DataControlsView = lazy(() => import('./components/DataControlsView').then(m => ({ default: m.DataControlsView })));
import { tauriApi, startupPhaseLabel, type StartupPhase, type PendingGrantInfo, type VaultInfo, type ChatThreadMeta } from './lib/tauri';
import { listen } from '@tauri-apps/api/event';
import { ensureBrowserWorkspaceWindow } from './lib/browserWorkspaceWindow';
import { ensurePreviewWindow } from './lib/previewWindow';
import { showAgentPointer, type AgentPointerEvent } from './lib/agentPointerOverlay';
import { startupFailureMessage } from './lib/startupError';
import { AgentPointerOverlay } from './components/AgentPointerOverlay';
import { learningApi, type CoreSkillInstallReply } from './lib/learning';
import { readBridge } from './lib/smartbridge';

type AppScreen = 'unlock' | 'main';

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  hasError: boolean;
  error: Error | null;
}

class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  constructor(props: ErrorBoundaryProps) {
    super(props);
    this.state = { hasError: false, error: null };
  }

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { hasError: true, error };
  }

  render() {
    if (this.state.hasError) {
      return (
        <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', height: '100vh', gap: '16px' }}>
          <h2>Something went wrong</h2>
          <p style={{ color: 'var(--text-muted)', maxWidth: '400px', textAlign: 'center' }}>
            {this.state.error?.message || 'An unexpected error occurred.'}
          </p>
          <button onClick={() => window.location.reload()} style={{ padding: '8px 24px' }}>
            Reload
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}

function MainApp() {
  const [screen, setScreen] = useState<AppScreen>('unlock');
  const [currentView, setCurrentView] = useState<ViewId>('chat');
  const [modelSetup, setModelSetup] = useState<'local' | 'providers'>();
  const [vaultId, setVaultId] = useState<string>('');
  const [vaultRoot, setVaultRoot] = useState<string>('');
  const [storageKind, setStorageKind] = useState<VaultInfo['storage_kind']>(undefined);
  const [autoLockMs, setAutoLockMs] = useState<number>(300000); // default 5 min
  const [showPair, setShowPair] = useState(false);
  const [pairNotice, setPairNotice] = useState('');
  const [windowsSetupFailed, setWindowsSetupFailed] = useState(false);
  const [bootError, setBootError] = useState('');
  const [startupPhase, setStartupPhase] = useState<StartupPhase>('STARTING');
  const [coreSkillsSetup, setCoreSkillsSetup] = useState<
    | { state: 'installing' }
    | { state: 'ready'; enabled: number; total: number }
    | { state: 'failed' }
    | null
  >(null);
  const coreSkillsVaultId = useRef('');
  const coreSkillsVaultRoot = useRef('');
  const coreSkillsReadyVaultId = useRef('');
  const coreSkillsReadyVaultRoot = useRef('');
  const coreSkillsAttempt = useRef(0);
  const bootstrappedRoot = useRef('');
  const bootGeneration = useRef(0);
  const bootRun = useRef<Promise<void>>(Promise.resolve());
  const bootMode = useRef<'local' | 'cloud' | 'hybrid' | null>(null);
  const manualModelControl = useRef(false);
  const [bootPolicyRevision, setBootPolicyRevision] = useState(0);
  // Changes synchronously at Vault session boundaries, even if React batches screens.
  const chatSessionGeneration = useRef(0);
  const screenRef = useRef(screen);
  screenRef.current = screen;
  const currentViewRef = useRef(currentView);
  currentViewRef.current = currentView;
  const pendingBrowserOpen = useRef(false);

  const initializeCoreSkills = useCallback(async (id: string, root: string) => {
    const attempt = ++coreSkillsAttempt.current;
    setCoreSkillsSetup({ state: 'installing' });
    try {
      const result: CoreSkillInstallReply = await learningApi.skillBuiltinInstall();
      const enabled = result.enabled + result.already_enabled;
      if (result.total !== 24 || enabled !== result.total) {
        throw new Error('Incomplete managed skill install');
      }
      if (attempt === coreSkillsAttempt.current && coreSkillsVaultId.current === id && coreSkillsVaultRoot.current === root && screenRef.current === 'main') {
        coreSkillsReadyVaultId.current = id;
        coreSkillsReadyVaultRoot.current = root;
        setCoreSkillsSetup({ state: 'ready', enabled, total: result.total });
      }
    } catch {
      if (attempt === coreSkillsAttempt.current && coreSkillsVaultId.current === id && coreSkillsVaultRoot.current === root && screenRef.current === 'main') {
        setCoreSkillsSetup({ state: 'failed' });
      }
    }
  }, []);

  const handleUnlock = useCallback((id: string, root: string, kind?: VaultInfo['storage_kind']) => {
    chatSessionGeneration.current += 1;
    bootMode.current = null;
    manualModelControl.current = false;
    const alreadyReady = id.length > 0 && root.length > 0
      && coreSkillsVaultId.current === id && coreSkillsVaultRoot.current === root
      && coreSkillsReadyVaultId.current === id && coreSkillsReadyVaultRoot.current === root;
    coreSkillsAttempt.current += 1;
    if (coreSkillsVaultId.current !== id || coreSkillsVaultRoot.current !== root) {
      coreSkillsVaultId.current = id;
      coreSkillsVaultRoot.current = root;
      coreSkillsReadyVaultId.current = '';
      coreSkillsReadyVaultRoot.current = '';
      setCoreSkillsSetup(null);
    }
    setPairNotice('');
    setShowPair(false);
    screenRef.current = 'main';
    setStorageKind(kind || 'legacy_drive');
    setVaultId(id);
    setVaultRoot(root);
    setScreen('main');
    if (!alreadyReady) void initializeCoreSkills(id, root);
  }, [initializeCoreSkills]);

  // Keep callback identity stable: detection and Windows unlock depend on it.
  const handleFirstUnlock = useCallback((id: string, root: string, kind?: VaultInfo['storage_kind']) => {
    handleUnlock(id, root, kind);
    setCurrentView('guide');
  }, [handleUnlock]);

  // Chat threads (2026-10-16): the sidebar's thread list. Threads are vault
  // Conversation records keyed by their first turn's session id; ChatView
  // materializes them on send and reports changes through onThreadsDirty.
  const [threads, setThreads] = useState<ChatThreadMeta[]>([]);
  const [activeSessionId, setActiveSessionId] = useState<string | null>(null);
  // In-flight run sessions (reported by ChatView via 'unoone:agent-activity'):
  // never offer deleting a thread whose model run is still going.
  const [generatingSessions, setGeneratingSessions] = useState<string[]>([]);
  const agentActiveRef = useRef(false);
  // New-chat / open-thread requests into the always-mounted ChatView, applied
  // through its nonce guard (StrictMode double-effects included).
  const [threadRequest, setThreadRequest] = useState<{ threadId: string | null; nonce: number } | null>(null);
  const threadNonceRef = useRef(0);
  // Dirty-counter effect: ChatView fires onThreadsDirty from the send path
  // AND the finally block, so refreshes are debounced through a timer ref
  // instead of firing the (scan + decrypt) list call twice per turn.
  const [threadsDirty, setThreadsDirty] = useState(0);
  const threadsRefreshTimerRef = useRef<number | null>(null);

  const refreshThreads = useCallback(() => {
    void tauriApi.chatListThreads(50)
      .then(result => setThreads(result.threads ?? []))
      .catch(() => undefined); // locked/absent vault: keep the last honest list
  }, []);

  const handleThreadsDirty = useCallback(() => {
    if (threadsRefreshTimerRef.current !== null) return; // a refresh is already scheduled
    threadsRefreshTimerRef.current = window.setTimeout(() => {
      threadsRefreshTimerRef.current = null;
      setThreadsDirty(n => n + 1);
    }, 300);
  }, []);

  useEffect(() => {
    if (screen !== 'main' || !vaultId) return;
    refreshThreads();
  }, [screen, vaultId, refreshThreads, threadsDirty]);

  const handleNewChat = useCallback(() => {
    threadNonceRef.current += 1;
    setThreadRequest({ threadId: null, nonce: threadNonceRef.current });
    setCurrentView('chat');
  }, []);

  // Collapsible left sidebar (owner directive, 2026-10-21): hiding it is
  // presentation only — the Sidebar stays mounted (its polls and run feed
  // keep living) and .main-content reflows into the reclaimed width. The
  // small reopen affordance sits at the top-left of the chat area for every
  // view. Choice persists per device; storage being unavailable must never
  // break the app (same pattern as the Sidebar's own group keys).
  const SIDEBAR_KEY = 'unoone.sidebar';
  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(() => {
    try { return window.localStorage.getItem(SIDEBAR_KEY) === 'min'; } catch { return false; }
  });
  const toggleSidebar = useCallback(() => {
    setSidebarCollapsed(prev => {
      const next = !prev;
      try { window.localStorage.setItem(SIDEBAR_KEY, next ? 'min' : 'open'); } catch { /* session-only */ }
      return next;
    });
  }, []);

  const handleOpenThread = useCallback((threadId: string) => {
    if (threadId === activeSessionId) { setCurrentView('chat'); return; }
    threadNonceRef.current += 1;
    setThreadRequest({ threadId, nonce: threadNonceRef.current });
    setCurrentView('chat');
  }, [activeSessionId]);

  const handleDeleteThread = useCallback((threadId: string) => {
    void (async () => {
      try {
        await tauriApi.chatDeleteThread(threadId);
      } catch {
        return; // never navigate away on a failed delete; the list stays as-is
      }
      refreshThreads();
      // Deleting the thread the panel is showing hands the user a clean
      // new chat — the same gesture a chat panel's delete expects.
      if (threadId === activeSessionId) handleNewChat();
    })();
  }, [activeSessionId, handleNewChat, refreshThreads]);

  // Threads are vault data: they die with the vault on every lock path.
  const clearThreadState = useCallback(() => {
    setThreads([]);
    setActiveSessionId(null);
    setThreadRequest(null);
    setGeneratingSessions([]);
    agentActiveRef.current = false;
  }, []);

  // Per-session in-flight runs reported by ChatView. Runs keyed by session;
  // only sessions materialized as threads (session id in the sidebar list)
  // can be affected by a delete, but the honest guard is simply membership.
  useEffect(() => {
    const onActivity = (e: Event) => {
      const detail = (e as CustomEvent<{ active: boolean; session?: string | null }>).detail;
      if (!detail || !detail.session) return;
      setGeneratingSessions(prev => {
        const next = new Set(prev);
        if (detail.active) next.add(detail.session as string);
        else next.delete(detail.session as string);
        return Array.from(next);
      });
    };
    window.addEventListener('unoone:agent-activity', onActivity);
    return () => window.removeEventListener('unoone:agent-activity', onActivity);
  }, []);

  // Ctrl+N (the first global shortcut handler): start a new chat from any
  // view, matching the AccessibilityView "Keyboard Navigation" promise.
  useEffect(() => {
    if (screen !== 'main') return;
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && (e.key === 'n' || e.key === 'N')) {
        e.preventDefault();
        handleNewChat();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [screen, handleNewChat]);

  const handleLock = useCallback(() => {
    chatSessionGeneration.current += 1;
    coreSkillsAttempt.current += 1;
    setCoreSkillsSetup(current => current?.state === 'installing' ? { state: 'failed' } : current);
    bootGeneration.current += 1;
    screenRef.current = 'unlock';
    void tauriApi.lockVault().catch(error => setBootError(`Lock cleanup failed: ${String(error)}`));
    bootstrappedRoot.current = '';
    setShowPair(false);
    setVaultId('');
    setVaultRoot('');
    setScreen('unlock');
    setCurrentView('chat');
    clearThreadState();
  }, [clearThreadState]);

  // SettingsView reports a just-saved Auto-Lock choice here so the policy
  // applies immediately in memory, without waiting for the next remount
  // (which re-fetches get_settings anyway). 0 = Never disables the
  // unattended lock entirely — a real value, never falsy-checked away.
  const applyAutoLock = useCallback((minutes: number) => {
    if (Number.isFinite(minutes) && minutes >= 0) setAutoLockMs(minutes * 60 * 1000);
  }, []);

  // Auto-lock (unattended) mode: the inactivity policy fires while the user
  // is away — identical model lifecycle to the manual lock since
  // 2026-10-22 (owner directive: locking never offloads): vault, agent runs,
  // recording and host commands close; the loaded model server survives so
  // coming back does not pay a full reload.
  // on re-unlock with the same root the boot chain short-circuits at
  // `get_model_status` instead of re-running (and if the server died while
  // locked, the Model Manager shows the real status and the user re-loads
  // from there — never a lie about a model that is not there).
  const handleAutoLock = useCallback(() => {
    chatSessionGeneration.current += 1;
    coreSkillsAttempt.current += 1;
    setCoreSkillsSetup(current => current?.state === 'installing' ? { state: 'failed' } : current);
    bootGeneration.current += 1;
    bootstrappedRoot.current = '';
    screenRef.current = 'unlock';
    void tauriApi.lockVaultSoft().catch(error =>
      // A soft-lock backend failure still locks the UI — fail safe, not open.
      setBootError(`Lock cleanup failed: ${String(error)}`)
    );
    setVaultId('');
    setVaultRoot('');
    setScreen('unlock');
    setCurrentView('chat');
    clearThreadState();
  }, [clearThreadState]);

  // OS session lock (2026-11-05, owner ask: lock automatically when Windows
  // leaves the user): the backend WTS watcher already locked the vault and
  // kept the model resident when Windows locked (Win+L, lock screen, sleep
  // transition). Here we only return the UI to the unlock screen — the
  // backend call already happened, unrequested by any user click.
  useEffect(() => {
    const promise = listen('unoone-session-locked', () => {
      if (screenRef.current !== 'main') return;
      chatSessionGeneration.current += 1;
      bootGeneration.current += 1;
      bootstrappedRoot.current = '';
      screenRef.current = 'unlock';
        setVaultId('');
      setVaultRoot('');
      setScreen('unlock');
      setCurrentView('chat');
      clearThreadState();
    });
    return () => { promise.then(fn => fn()).catch(() => undefined); };
  }, [clearThreadState]);

  useEffect(() => {
    const cancelAutomaticBoot = () => { manualModelControl.current = true; bootGeneration.current += 1; setPairNotice(''); };
    const bridgeModeChanged = (event: Event) => {
      const mode = (event as CustomEvent<{ mode?: string }>).detail?.mode;
      if (screenRef.current !== 'main' || (mode !== 'local' && mode !== 'cloud' && mode !== 'hybrid')) return;
      const previousMode = bootMode.current;
      if (previousMode === mode) return;
      bootMode.current = mode;
      // Local and Hybrid share the same local boot. An explicit model action
      // keeps its existing priority over automatic startup.
      if (manualModelControl.current || (previousMode !== null && previousMode !== 'cloud' && mode !== 'cloud')) return;
      bootGeneration.current += 1;
      bootstrappedRoot.current = '';
      setBootPolicyRevision(value => value + 1);
    };
    const paired = () => { setShowPair(false); setPairNotice(''); setBootError(''); };
    const detached = () => {
      ++bootGeneration.current;
      setPairNotice('Pack set aside. A replacement requires a new download decision.');
      setShowPair(true);
      setBootError('');
    };
    window.addEventListener('unoone:local-pair-detached', detached);
    const chatReady = () => { setShowPair(false); setBootError(''); };
    window.addEventListener('unoone:local-chat-ready', chatReady);
    window.addEventListener('unoone:local-pair-ready', paired);
    window.addEventListener('unoone:model-manual-control', cancelAutomaticBoot);
    window.addEventListener('unoone:smartbridge-mode-changed', bridgeModeChanged);
    return () => {
      window.removeEventListener('unoone:smartbridge-mode-changed', bridgeModeChanged);
      window.removeEventListener('unoone:model-manual-control', cancelAutomaticBoot);
      window.removeEventListener('unoone:local-chat-ready', chatReady);
      window.removeEventListener('unoone:local-pair-ready', paired);
      window.removeEventListener('unoone:local-pair-detached', detached);
    };
  }, []);

  // Load the auto-lock policy from the vault store; re-fetch when vaultId
  // changes. 0 = Never — a real value, not a missing one: the old
  // `if (settings?.auto_lock_minutes)` falsy-checked it away and left the
  // hardcoded 5-minute default standing, so choosing Never kept the app
  // locking every 5 minutes. When SettingsView saves a new Auto-Lock choice
  // it calls applyAutoLock directly, so an edit applies immediately instead
  // of after a remount.
  useEffect(() => {
    if (screen !== 'main' || !vaultId) return;
    tauriApi.getSettings(vaultRoot || '').then(settings => {
      if (settings && typeof settings.auto_lock_minutes === 'number') {
        setAutoLockMs(settings.auto_lock_minutes * 60 * 1000);
      } else {
        setAutoLockMs(300000); // documented default: 5 minutes
      }
    }).catch(e => {
      console.error('[App] getSettings failed:', e);
      setBootError(prev => prev || `Settings load failed: ${e instanceof Error ? e.message : String(e)}`);
    });
  }, [screen, vaultId, vaultRoot]);

  // SmartBridge mode is encrypted in the Vault, so automatic chat model
  // boot waits for unlock. Cloud-only does not need a local chat server;
  // Local and Hybrid continue through the native model decision below.
  // The backend owns EmbeddingGemma warmup separately from this effect.
  useEffect(() => {
    const bootRoot = vaultRoot;
    if (screen !== 'main' || !bootRoot || !storageKind) return;
    // The backend's single native decision function
    // admits an already-present, hash-verified file or refuses; a start is
    // only reported successful after a real inference smoke. Nothing is
    // downloaded. Failure lands in Limited mode with the native reason.
    if (bootstrappedRoot.current === bootRoot) return;
    // The chain runs once per root. Lock and manual model control invalidate
    // its generation; effect cleanup on an unrelated render does not.
    bootstrappedRoot.current = bootRoot;
    const generation = bootGeneration.current;
    const assertCurrent = () => {
      if (generation !== bootGeneration.current) throw new Error('Model startup cancelled.');
    };
    const previousRun = bootRun.current;
    bootRun.current = (async () => {
      try {
        // A mode flip cannot overlap two native start requests. Wait for an
        // older generation to settle, then read the current saved mode.
        await previousRun.catch(() => undefined);
        assertCurrent();
        setBootError('');
        const bridge = await readBridge(invoke);
        assertCurrent();
        bootMode.current = bridge?.mode ?? null;
        if (bridge?.mode === 'cloud') return;
        // The backend waits on authoritative validation flags, even if unlock
        // advances the display phase while the asset sweep is still running.
        assertCurrent();
        // Signed pairs must bypass the legacy host cache, including when
        // chat survived a lock but the embedding process did not. This IPC
        // never asks for consent and has no path to the downloader.
        if (storageKind === 'local') {
          setPairNotice('Checking installed local chat and private search…');
          try {
            const paired = await invoke<string | null>('resume_managed_pair');
            assertCurrent();
            setPairNotice('');
            if (paired !== null) {
              if (!paired) throw new Error('Could not confirm local startup. Retry in Models.');
              setShowPair(false);
              return;
            }
          } catch (error) {
            assertCurrent();
            // Separate from bootError: chat READY alone does not repair search.
            setPairNotice(pairFailure(error) || 'Local startup interrupted. Retry in Models.');
            setShowPair(true);
            return;
          }
        }
        // A still-serving model after a lock (manual lock keeps it since
        // 2026-10-22; auto-lock always kept it) must not pay the drive lane's
        // stop-before-replacement + full re-hash. When something is resident
        // AND passes its own health check, keep it; anything else runs the
        // normal chain. A dead server while locked falls through and starts.
        const resident0 = await tauriApi.getModelStatus();
        if (resident0 === 'LOADED' || resident0 === 'GENERATING') {
          const residentHealth = await tauriApi.checkModelHealth();
          if (residentHealth.model_id) return;
        }
        if (storageKind === 'local') {
          assertCurrent();
          const resumed = await invoke<boolean>('resume_approved_local_model', { vaultRoot: bootRoot });
          assertCurrent();
          if (resumed) {
            setShowPair(false);
            return;
          }
          // A new vault or a manual-only model is normal. Do not run the
          // manifest boot ladder or report an error for an empty install.
          const installed = await tauriApi.listModels(bootRoot).catch(() => null);
          assertCurrent();
          if (Array.isArray(installed) && !installed.some(m => m.available && !m.user_provided)) {
            setShowPair(true);
            return;
          }
        }
        const selection = await tauriApi.selectDesktopModel(bootRoot);
        assertCurrent();
        const desktopModel = selection.model;
        const config = selection.config;
        await tauriApi.detectAcceleration();
        // Prefer the digest-verified host cache when the model is staged
        // there: same bytes (keyed by the manifest sha256), read from the
        // host disk instead of the slow USB drive. The cheap status probe
        // never hashes the multi-GB model; anything but a verified staged
        // copy falls back to the drive path.
        let bootModelPath = desktopModel.path;
        try {
          const cacheStatus = await tauriApi.modelCacheStatus(desktopModel.path, bootRoot);
          if (cacheStatus.staged && cacheStatus.cached_path) {
            bootModelPath = cacheStatus.cached_path;
          }
        } catch {
          // No manifest hash / no cache yet — boot from the drive as before.
        }
        assertCurrent();
        await tauriApi.startModelServer({
          ...config,
          model_path: bootModelPath,
          mmproj_path: desktopModel.mmproj_path,
        }, bootRoot);
        assertCurrent();
        const health = await tauriApi.checkModelHealth();
        if (!health.model_id) {
          throw new Error('The model server responded without a verified model identity.');
        }
      } catch (e) {
        if (generation !== bootGeneration.current) return;
        // The backend owns the phase truth on start failures: llama.rs sets
        // READY when a previous healthy server is retained and Limited only
        // when nothing is serving. Overwriting that from here latched a
        // false "LIMITED MODE" banner while the model kept working
        // (live-caught 2026-10-13), so latch Limited only when nothing is
        // actually loaded.
        let liveStatus: string | null = null;
        try {
          liveStatus = await tauriApi.getModelStatus();
          if (generation !== bootGeneration.current) return;
          if (liveStatus !== 'LOADED' && liveStatus !== 'GENERATING') {
            await tauriApi.setStartupLimited();
          }
        } catch {
          if (generation !== bootGeneration.current) return;
          await tauriApi.setStartupLimited().catch(() => undefined);
        }
        if (generation !== bootGeneration.current) return;
        setBootError(startupFailureMessage(e, liveStatus));
        if(storageKind==='local' && liveStatus!=='LOADED' && liveStatus!=='GENERATING')setShowPair(true);
      }
    })();
  }, [screen, vaultRoot, storageKind, bootPolicyRevision]);

  useEffect(() => {
    if (screen !== 'main') return;
    let active = true;
    const refresh = () => {
      void tauriApi.getStartupStatus()
        .then(status => {
          if (active) {
            setStartupPhase(status.phase);
            // A start failure while a previous server stays retained does not
            // keep the installation limited: once the phase truth returns to
            // READY, the stale failure warning goes with it.
            if (status.phase === 'READY') setBootError('');
          }
        })
        .catch(() => undefined);
    };
    refresh();
    const interval = window.setInterval(refresh, 1000);
    return () => {
      active = false;
      window.clearInterval(interval);
    };
  }, [screen]);

  // Lock immediately when the canonical Pocket AI pen drive is removed.
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    void listen<string>('pai-disconnected', () => {
      if (!active || storageKind === 'local') return;
      handleLock();
      setBootError('UnoOne storage was disconnected. Inference and recording were stopped and the vault was locked.');
    }).then(fn => { unlisten = fn; });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [handleLock, storageKind]);

  // Defect #31 (live-caught 2026-09-14): the blur auto-lock calls
  // handleLock → stop_model_server, which killed an in-flight agent task —
  // a long-coding acceptance run died at 3/4 files the moment the window
  // lost focus for 5 minutes, and the panel then honestly reported the
  // model manager as torn down. An active run is not idle: while one is in
  // flight (ChatView reports activity via 'unoone:agent-activity'), the
  // auto-lock defers and locks once the run lands (or the window
  // refocuses). Manual lock — the Lock button, Ctrl+L, or pen-drive
  // removal — is explicit user intent and still acts immediately.
  useEffect(() => {
    const onActivity = (e: Event) => {
      agentActiveRef.current = (e as CustomEvent<{ active: boolean }>).detail.active;
    };
    window.addEventListener('unoone:agent-activity', onActivity);
    return () => window.removeEventListener('unoone:agent-activity', onActivity);
  }, []);

  // Cross-panel bridge (2026-09-14 OCR/blind-aid alignment): any lane that
  // hands a question or a frame to the chat panel (e.g. AccessibilityView's
  // "Ask in Chat") also brings the user to that panel, so the answer lands
  // in front of them instead of in a hidden tab.
  useEffect(() => {
    const onAsk = () => setCurrentView('chat');
    window.addEventListener('unoone:ask-in-chat', onAsk);
    return () => window.removeEventListener('unoone:ask-in-chat', onAsk);
  }, []);

  // Do not steal typing focus when the agent requests the browser.
  useEffect(() => {
    let disposed = false;
    const subscription = listen('unoone:ensure-browser-workspace', () => {
      if (disposed || screenRef.current !== 'main') return;
      if (currentViewRef.current === 'chat' || currentViewRef.current === 'browser') {
        void ensureBrowserWorkspaceWindow(false);
      } else {
        pendingBrowserOpen.current = true;
        setCurrentView('chat');
      }
    });
    return () => {
      disposed = true;
      void subscription.then(unlisten => unlisten()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (!pendingBrowserOpen.current) return;
    if (currentView !== 'chat' && currentView !== 'browser') return;
    pendingBrowserOpen.current = false;
    void ensureBrowserWorkspaceWindow(false);
  }, [currentView]);

  // The OS cursor is real, but native screenshots omit its sprite. Mirror
  // every delivered computer-use pointer action into the click-through marker
  // window so the user sees the same arrow/glow cue while the agent works.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<AgentPointerEvent>('desktop-pointer', event => {
      void showAgentPointer(event.payload);
    }).then(fn => { unlisten = fn; });
    return () => { unlisten?.(); };
  }, []);

  // The agent's live website preview (web.preview): the backend stages a
  // bounded mirror of the site and emits 'unoone:ensure-preview-window' with
  // the entry path; this listener opens the window through the same proven
  // JS path, and a ~1.5s heartbeat polls the backend so the mirror re-stages
  // and the preview window reloads whenever the agent keeps editing the
  // site — no web server anywhere. The heartbeat stops when the backend
  // reports the session is no longer active.
  const [previewActive, setPreviewActive] = useState(false);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen<{ path: string }>('unoone:ensure-preview-window', event => {
      if (screenRef.current !== 'main') return;
      setPreviewActive(true);
      void ensurePreviewWindow(event.payload.path);
    }).then(fn => { unlisten = fn; });
    return () => { unlisten?.(); };
  }, []);
  useEffect(() => {
    if (!previewActive || screen !== 'main') return;
    const id = window.setInterval(() => {
      void tauriApi.previewPoll()
        .then(result => { if (!result.active) setPreviewActive(false); })
        .catch(() => {});
    }, 1500);
    return () => { window.clearInterval(id); };
  }, [previewActive, screen]);

  // In-chat folder-grant approval (2026-10-03): when an agent run hits a
  // path outside every granted folder, the backend (running on a tool
  // thread, bounded, deny-by-default) emits 'unoone:folder-grant-request'
  // and waits for the human. This banner shows the card in EVERY view —
  // the user may be on Settings or Browser when the agent asks — and the
  // buttons only record the decision; the grant itself (validations, store
  // write, vault audit) runs in the backend exactly like the Settings
  // lane. 'unoone:folder-grant-resolved' clears a card whose wait ended
  // (granted, declined, or timed out).
  const [grantCards, setGrantCards] = useState<PendingGrantInfo[]>([]);
  const [grantAnswersPending, setGrantAnswersPending] = useState<number[]>([]);
  const [grantAnswerErrors, setGrantAnswerErrors] = useState<Record<number, string>>({});
  const [grantResolutionFailures, setGrantResolutionFailures] = useState<Array<{ requestId: number; reason: string }>>([]);
  useEffect(() => {
    let unlistenRequest: (() => void) | undefined;
    let unlistenResolved: (() => void) | undefined;
    // Re-sync on mount: a card may have been emitted before this listener
    // attached.
    void tauriApi.agentPendingFolderGrants()
      .then(cards => setGrantCards(cards))
      .catch(() => {});
    void listen<PendingGrantInfo>('unoone:folder-grant-request', event => {
      setGrantCards(prev =>
        prev.some(card => card.request_id === event.payload.request_id)
          ? prev
          : [...prev, event.payload]
      );
    }).then(fn => { unlistenRequest = fn; });
    void listen<{ request_id: number; outcome: 'granted' | 'declined' | 'timeout' | 'failed'; reason?: string }>(
      'unoone:folder-grant-resolved',
      event => {
        if (event.payload.outcome === 'failed') {
          setGrantResolutionFailures(prev => [
            ...prev.filter(item => item.requestId !== event.payload.request_id),
            {
              requestId: event.payload.request_id,
              reason: event.payload.reason || 'The folder grant could not be completed.',
            },
          ]);
        }
        setGrantCards(prev =>
          prev.filter(card => card.request_id !== event.payload.request_id)
        );
        setGrantAnswersPending(prev => prev.filter(id => id !== event.payload.request_id));
        setGrantAnswerErrors(prev => {
          const next = { ...prev };
          delete next[event.payload.request_id];
          return next;
        });
      }
    ).then(fn => { unlistenResolved = fn; });
    return () => { unlistenRequest?.(); unlistenResolved?.(); };
  }, []);

  const answerGrantCard = async (requestId: number, approved: boolean) => {
    if (grantAnswersPending.includes(requestId)) return;
    setGrantAnswersPending(prev => [...prev, requestId]);
    setGrantAnswerErrors(prev => {
      const next = { ...prev };
      delete next[requestId];
      return next;
    });
    try {
      await tauriApi.agentRespondFolderGrant(requestId, approved);
      // An accepted answer is not a completed grant. The backend's resolved
      // event is the only signal that removes the card.
    } catch (error) {
      setGrantAnswersPending(prev => prev.filter(id => id !== requestId));
      setGrantAnswerErrors(prev => ({
        ...prev,
        [requestId]: `Could not send folder decision: ${error instanceof Error ? error.message : String(error)}`,
      }));
    }
  };

  // Auto-lock policy (per user's selected setting, honored exactly):
  // `autoLockMs === 0` is Never — NO inactivity lock fires at all. Any other
  // value locks the UI via the SOFT path (handleAutoLock) after the window is
  // unfocused for that long; an in-flight agent run defers the lock until it
  // lands or the window refocuses. Manual lock (Sidebar, Ctrl+L) and
  // pen-drive removal take the hard path (handleLock) immediately — explicit
  // user intent tears the model server down with everything else.
  useEffect(() => {
    if (screen !== 'main' || autoLockMs <= 0) return;
    let timer: number | null = null;
    let recheck: number | null = null;
    const lockIfIdle = () => {
      if (agentActiveRef.current) {
        // An agent run is in flight — never lock mid-task; re-check until
        // it ends or the window refocuses.
        recheck = window.setTimeout(lockIfIdle, 30_000);
        return;
      }
      handleAutoLock();
    };
    const handleBlur = () => {
      timer = window.setTimeout(lockIfIdle, autoLockMs);
    };
    const handleFocus = () => {
      if (timer) window.clearTimeout(timer);
      if (recheck) window.clearTimeout(recheck);
      timer = null;
      recheck = null;
    };
    window.addEventListener('blur', handleBlur);
    window.addEventListener('focus', handleFocus);
    return () => {
      window.removeEventListener('blur', handleBlur);
      window.removeEventListener('focus', handleFocus);
      if (timer) window.clearTimeout(timer);
      if (recheck) window.clearTimeout(recheck);
    };
  }, [screen, handleAutoLock, autoLockMs]);

  if (screen === 'unlock') {
    return (
      <ErrorBoundary>
        <UnlockScreen onWindowsSetupFailure={() => setWindowsSetupFailed(true)} onUnlock={handleUnlock} onFirstUnlock={handleFirstUnlock} />
      </ErrorBoundary>
    );
  }

  // Defect #27 (live-caught 2026-09-13): ChatView held the whole conversation
  // in component state, so navigating to any other tab unmounted it — the
  // conversation was destroyed, and an agent run still in flight had its
  // result silently discarded when it landed (setMessages on an unmounted
  // component is a no-op). After core Skills setup succeeds,
  // ChatView stays mounted for the session and is only hidden while another
  // view is active, so the conversation and any running task survive tab switches.
  const chatSkillState = coreSkillsSetup?.state;
  const chatSkillsBlocked = chatSkillState === 'installing' || chatSkillState === 'failed';
  const renderView = () => {
    switch (currentView) {
      case 'chat':
        return null; // ChatView is always mounted below.
      case 'guide':
        return <GettingStarted
          onNavigate={setCurrentView}
          coreSkillsSetup={coreSkillsSetup}
          onRetryCoreSkills={() => void initializeCoreSkills(vaultId, vaultRoot)}
        />;
      case 'datacontrols':
        return <DataControlsView />;
      case 'memory':
        return <MemoryExplorer onOpenThread={handleOpenThread} revision={threadsDirty} />;
      case 'vault':
        return <VaultView onLock={handleLock} />;
      case 'model':
        return <ModelManager setup={modelSetup} onBackToChat={() => { setModelSetup(undefined); setCurrentView('chat'); }} />;
      case 'browser':
        return <BrowserWorkspace />;
      case 'knowledge':
        return <KnowledgeView />;
      case 'accessibility':
        return <AccessibilityView />;
      case 'capability':
        return <CapabilityProfile />;
      case 'hardware':
        return <HardwareProfile />;
      case 'settings':
        return <SettingsView vaultRoot={vaultRoot} onAutoLockChanged={applyAutoLock} />;
      default:
        return null; // ChatView is always mounted below.
    }
  };

  return (
    <ErrorBoundary>
      <div className={`app-shell${sidebarCollapsed ? ' sidebar-collapsed' : ''}`}>
        <Sidebar
          currentView={currentView}
          onNavigate={setCurrentView}
          onLock={handleLock}
          threads={threads}
          activeSessionId={activeSessionId}
          runBlockingThreads={generatingSessions}
          onNewChat={handleNewChat}
          onOpenThread={handleOpenThread}
          onDeleteThread={handleDeleteThread}
        />
        <div className="main-content" style={{ minWidth: 0 }}>
          <button
            type="button"
            className="sidebar-toggle"
            data-testid="sidebar-toggle"
            aria-expanded={!sidebarCollapsed}
            aria-label={sidebarCollapsed ? 'Show the sidebar' : 'Hide the sidebar'}
            title={sidebarCollapsed ? 'Show the sidebar' : 'Hide the sidebar'}
            onClick={toggleSidebar}
          >
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
              <rect x="3" y="4" width="18" height="16" rx="2" />
              <line x1="9" y1="4" x2="9" y2="20" />
            </svg>
          </button>
          {startupPhase !== 'READY' && (
            <div role="status" data-testid="startup-notice" style={{ padding: '12px 52px', overflowWrap: 'anywhere', background: 'var(--bg-secondary)', color: 'var(--text-secondary)', borderBottom: '1px solid var(--border)', fontSize: '12px' }}>
              {startupPhaseLabel(startupPhase)}
            </div>
          )}
          {windowsSetupFailed && <div role="alert">
            Your vault opened. Windows unlock could not be enabled. Retry under Settings → Security.
            <button type="button" className="btn btn-secondary" onClick={() => setWindowsSetupFailed(false)}>Dismiss</button>
          </div>}
          {bootError && (
            <div role="alert" style={{ padding: '12px 52px', overflowWrap: 'anywhere', background: 'var(--error-bg, #3a1c1c)', color: 'var(--error-text, #ff9e9e)', borderBottom: '1px solid var(--border)', fontSize: '13px' }}>
              Startup error: {bootError}
            </div>
          )}
          {storageKind === 'local' && pairNotice && <div role="status" style={{padding:'8px 52px'}}>{pairNotice}</div>}
          {storageKind === 'local' && showPair && (
            <section aria-label="Set up chat">
              <button className="btn btn-primary" onClick={() => { setModelSetup('local'); setCurrentView('model'); }}>Set up a local model</button>
              <button className="btn btn-secondary" onClick={() => { setModelSetup('providers'); setCurrentView('model'); }}>Connect an AI provider</button>
              <details>
                <summary>Installation and repair options</summary>
                <LocalPair allowSetup={false} key={vaultId || vaultRoot} />
              </details>
            </section>
          )}
          <CloudReview />
          {grantResolutionFailures.map(failure => (
            <div key={failure.requestId} role="alert" style={{ padding: '12px 16px' }}>
              Folder access request failed: {failure.reason}{' '}
              <button
                type="button"
                onClick={() => setGrantResolutionFailures(prev => prev.filter(item => item.requestId !== failure.requestId))}
              >
                Dismiss
              </button>
            </div>
          ))}
          {grantCards.map(card => (
            <div
              key={card.request_id}
              style={{
                display: 'flex',
                alignItems: 'center',
                gap: '12px',
                padding: '12px 16px',
                background: 'var(--surface-secondary)',
                borderBottom: '1px solid var(--border)',
                fontSize: '13px',
                flexWrap: 'wrap',
              }}
            >
              <div style={{ flex: 1, minWidth: '220px' }}>
                <strong>Agent folder access request</strong>
                <div style={{ color: 'var(--text-secondary)' }}>
                  The agent wants to reach <code>{card.path}</code>. Grant access to{' '}
                  <code>{card.proposed_folder}</code>?
                </div>
                {grantAnswersPending.includes(card.request_id) && (
                  <div role="status">Waiting for the folder decision to finish…</div>
                )}
                {grantAnswerErrors[card.request_id] && (
                  <div role="alert">{grantAnswerErrors[card.request_id]}</div>
                )}
              </div>
              <div style={{ display: 'flex', gap: '8px' }}>
                <button
                  className="btn btn-primary"
                  disabled={grantAnswersPending.includes(card.request_id)}
                  onClick={() => answerGrantCard(card.request_id, true)}
                >
                  Grant
                </button>
                <button
                  className="btn btn-secondary"
                  disabled={grantAnswersPending.includes(card.request_id)}
                  onClick={() => answerGrantCard(card.request_id, false)}
                >
                  Deny
                </button>
              </div>
            </div>
          ))}
          {currentView === 'chat' && chatSkillsBlocked && (
            <section aria-label="Chat Skills setup" role={chatSkillState === 'failed' ? 'alert' : 'status'} style={{ padding: '24px 52px' }}>
              <h2>Finish core Skills setup to use Chat</h2>
              <p>{chatSkillState === 'installing'
                ? 'Installing the 24 core Skills in this Vault. Chat will be ready when installation finishes.'
                : 'Core Skills setup did not finish. The Vault is still available; retry setup to use Chat.'}</p>
              {chatSkillState === 'failed' && (
                <button type="button" className="btn btn-primary" onClick={() => void initializeCoreSkills(vaultId, vaultRoot)}>Retry Skills setup</button>
              )}
            </section>
          )}
          {!chatSkillsBlocked && <div
            style={currentView === 'chat' ? undefined : { display: 'none' }}
            aria-hidden={currentView !== 'chat'}
          >
            <ChatView
              key={chatSessionGeneration.current}
              sessionGeneration={chatSessionGeneration}
              active={currentView === 'chat'}
              onOpenModels={() => { setModelSetup('local'); setCurrentView('model'); }}
              onOpenProviders={() => { setModelSetup('providers'); setCurrentView('model'); }}
              threadRequest={threadRequest}
              onSessionChange={setActiveSessionId}
              onThreadsDirty={handleThreadsDirty}
            />
          </div>}
          <Suspense fallback={<div role="status" aria-live="polite" style={{ padding: '24px', color: 'var(--text-secondary)' }}>Loading this section…</div>}>
            {renderView()}
          </Suspense>
        </div>
        <BrowserDock
          visible={currentView === 'chat' || currentView === 'browser'}
          chat={currentView === 'chat'}
          blocked={grantCards.length > 0}
          sidebarCollapsed={sidebarCollapsed}
        />
      </div>
    </ErrorBoundary>
  );
}

function App() {
  if (window.location.hash === '#agent-pointer-overlay') {
    return <AgentPointerOverlay />;
  }
  return <MainApp />;
}

export default App;
