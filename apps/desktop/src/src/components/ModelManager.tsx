import { SmartDeploy } from './SmartDeploy';
import { invoke as reviewIpc } from '@tauri-apps/api/core';
import { labControls, smartBridgeUi } from '../lib/experimental';
import { useState, useEffect, useRef } from 'react';
import { modelChoices } from '../lib/modelChoices';
import { SmartBridgePanel } from './SmartBridgePanel';
import { ModelReadinessPanel } from './ModelReadinessPanel';
import { ModelSetupWizard, LocalStateBadge } from './ModelSetupWizard';
import { fetchAssessment, gib, type Assessment } from './localModelLane';
import { modelReadiness, TRUSTED_HOST_DISCLOSURE, CODING_ISOLATION_DISCLOSURE } from '../lib/readiness';
import { tauriApi, type ModelInfo, type ModelConfig, type ModelStatus, type AccelerationBackend, type SecurityLevel, type ModelCacheStatus, type ContextBudget, type StartReport, type StartupPhase, startupPhaseLabel } from '../lib/tauri';

/** Separator/case-insensitive path equality: the boot chain and the loaded
 * server may report the same model file with mixed \\ and / separators (a
 * live-proven miss, 2026-10-13). A byte-exact compare must never gate the
 * "which model is running" indicator. */
/** Strip the Windows extended-length (\\?\) prefix that canonical roots carry:
 * the vault root on the drive lane is canonicalized, so model-card paths come
 * back \\?\-prefixed while a serving identity adopted from a start report or
 * health is the bare path llama launched with. A byte compare that keeps the
 * prefix silently misses the live server (owner-caught 2026-10-20 legacy). */
const stripLongPathPrefix = (p: string) => p.trim().replace(/^\\\\\?\\/, '');

/**
 * Owner directive 2026-10-22: every model card states what the model is
 * for. Derived from the artifact's OWN GGUF metadata (tool capability from
 * the chat template, MoE from declared experts) — not a hand-written hope.
 * The gemma-3-27b template has no native tool protocol. UNOONE's bounded
 * desktop and Browser Workspace lanes can still use its strict host-validated
 * JSON bridge; account connectors and the full tool catalog still require
 * native support.
 */
const modelUsageLine = (model: ModelInfo): string => {
  const tools = model.tool_capable;
  const moe = model.moe === true;
  if (tools === false) {
    return 'No native function-call template. UNOONE can use a strict, host-validated bridge for desktop, Browser Workspace, files, documents, and scoped coding. Account connectors and the full tool catalog still need native support.';
  }
  if (tools === true) {
    return `${moe ? 'Mixture of experts · ' : ''}Chat and native tool calls. Tools still require permissions and setup.`;
  }
  return 'Native tool capability unknown (unreadable metadata); tool-dependent actions may be refused until the artifact is verified.';
};

const chatSelectable = (m: ModelInfo) => m.artifact_role !== 'embedding_or_ranking' && m.artifact_role !== 'projector';
const selectedProjector = (m: ModelInfo | undefined, saved?: ModelConfig) => {
  if (!m?.user_provided || !saved) return m?.mmproj_path;
  return saved.mmproj_path && m.mmproj_candidates?.includes(saved.mmproj_path) ? saved.mmproj_path : undefined;
};
type AdapterIdentity = Required<Pick<ModelConfig, 'lora_adapter_path' | 'lora_adapter_sha256' | 'lora_base_sha256'>>;
const sameModelPath = (left: string, right: string) =>
  stripLongPathPrefix(left).replace(/\\/g, '/').toLowerCase() ===
  stripLongPathPrefix(right).replace(/\\/g, '/').toLowerCase();

// A completed start report is the only source of reusable adapter identity.
// A fallback to another tier must not attach that adapter to the requested model.
const acceptedAdapterForModel = (report: StartReport, modelPath: string, cachedPath?: string | null): AdapterIdentity | null | undefined => {
  if (!sameModelPath(report.requested_model_path, modelPath) ||
      !(sameModelPath(report.started_model_path, modelPath) ||
        (cachedPath && sameModelPath(report.started_model_path, cachedPath))) ||
      !sameModelPath(report.started_config.model_path, report.started_model_path)) return undefined;
  const { lora_adapter_path, lora_adapter_sha256, lora_base_sha256 } = report.started_config;
  return lora_adapter_path && lora_adapter_sha256 && lora_base_sha256
    ? { lora_adapter_path, lora_adapter_sha256, lora_base_sha256 }
    : null;
};

/** Basename-normalized compare: the boot chain can start from the digest-verified
 * host-cache alias, so the health identity (a cache path) must still match the
 * model card (a drive path). Imported files can share a basename. */
const sameModelBase = (left: string, right: string) => {
  const base = (p: string) => p.replace(/\\/g, '/').toLowerCase().trim().split('/').pop() ?? p;
  return base(left) === base(right) && base(left).toLowerCase().endsWith('.gguf');
};

/** The backend start report names the serving identity on the local-install
 * lane only — legacy drive starts (and every boot on this lane) write none
 * (owner-caught 2026-10-20: the pane kept a boot-time identity after a load
 * driven outside this page). When the report is missing, the identity comes
 * from the live server itself: check_model_health.model_id is the same
 * authoritative path the health gate verified, matched against the model
 * cards with the same compares the running badge uses (plus the cache-alias
 * basename, because the boot lane may have started from the staged copy). */
async function adoptServingIdentityFromHealth(
  models: ModelInfo[],
  ifActive: () => boolean,
  adopt: (modelPath: string, mmprojPath?: string) => void,
  cache?: Record<string, ModelCacheStatus | null>,
): Promise<string | null> {
  if (!models.length) return null;
  try {
    const health = (await tauriApi.checkModelHealth()) as { model_id?: string } | null;
    const modelId = health?.model_id;
    if (!ifActive() || !modelId) return null;
    const exact = models.find(m => sameModelPath(m.path, modelId));
    if (exact) { adopt(exact.path, exact.mmproj_path ?? undefined); return exact.path; }
    const aliases = models.filter(m => { const status = cache?.[m.path]; return !!status?.staged && !!status.cached_path && sameModelPath(status.cached_path, modelId); }); if (aliases.length === 1) { adopt(aliases[0].path, aliases[0].mmproj_path ?? undefined); return aliases[0].path; }
  } catch { /* health probe failed: keep the last pane identity */ }
  return null;
}

/** Re-bind the pane-held runtime config to the serving identity without
 * losing the rest of the config fields. No-op when it already names the
 * live model (no state churn). */
const rebindRuntimeToModel = (
  prev: ModelConfig | null | undefined,
  modelPath: string,
  mmprojPath?: string,
): ModelConfig => {
  if (prev?.model_path && sameModelPath(prev.model_path, modelPath)) {
    // Health identity does not report projector identity. Keep an explicit
    // owner-selected candidate when the caller has no authoritative value.
    if (mmprojPath === undefined || prev.mmproj_path === mmprojPath) return prev;
    return { ...prev, mmproj_path: mmprojPath };
  }
  // Health alone cannot transfer the previous model's adapter identity.
  return {
    ...(prev ?? ({} as ModelConfig)), model_path: modelPath, mmproj_path: mmprojPath,
    lora_adapter_path: undefined, lora_adapter_sha256: undefined, lora_base_sha256: undefined,
  };
};

function LocalModelStartup({ vaultRoot, canEnable }: { vaultRoot: string; canEnable: boolean }) {
  const [model, setModel] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  useEffect(() => {
    let current = true;
    void reviewIpc<string | null>('local_startup_preference', { vaultRoot })
      .then(name => {
        if (current) {
          setModel(name);
          setLoaded(true);
        }
      })
      .catch(reason => { if (current) setError(String(reason)); });
    return () => { current = false; };
  }, [vaultRoot]);

  const save = async (enabled: boolean) => {
    setBusy(true);
    setError('');
    try {
      setModel(await reviewIpc<string | null>('local_startup_preference', { vaultRoot, enabled }));
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="model-startup-preference">
      <p role="status">{model ? `Starts after Vault unlock: ${model}` : 'Automatic startup for user models is off.'}</p>
      <button type="button" className="btn btn-secondary" disabled={!loaded || !canEnable || busy} onClick={() => void save(true)}>
        Start the running user model automatically
      </button>
      {model && (
        <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => void save(false)}>
          Turn off automatic startup
        </button>
      )}
      {error && <p role="alert">{error}</p>}
    </div>
  );
}

export function ModelManager({ onBackToChat, setup }: {
  onBackToChat?: () => void;
  setup?: 'local' | 'providers';
} = {}) {
  const [models, setModels] = useState<ModelInfo[]>([]);
  const [settingUp, setSettingUp] = useState(false);
  const [runtimeNote, setRuntimeNote] = useState('');
  const [localInstall, setLocalInstall] = useState(true);
  // Native three-state labels for declared local files (Qualified / Works here /
  // Unknown), keyed by path. Display only: the backend re-decides on Load.
  const [assessment, setAssessment] = useState<Assessment | null>(null);
  const localReports = assessment?.local_models ?? [];
  const [selectedModelPath, setSelectedModelPath] = useState<string>('');
  const [modelStatus, setModelStatus] = useState<ModelStatus>('NOT_LOADED');
  // Honest gate wait (2026-11-12 cure): while the model lane reports
  // NOT_LOADED, the startup asset gate may still be verifying the package.
  // The pane follows the live startup phase and renders WHY the model has
  // not started instead of a bare NOT_LOADED (owner: the Model Manager used
  // to read NOT_LOADED for minutes during the gate with no explanation).
  const [gatePhase, setGatePhase] = useState<StartupPhase | null>(null);
  const [loadingModel, setLoadingModel] = useState(false);
  const [section,setSection] = useState<'local'|'providers'>(setup === 'providers' ? 'providers' : 'local');
  const [visitedLocal,setVisitedLocal] = useState(setup !== 'providers');
  const [switchPhase,setSwitchPhase] = useState('');
  const [elapsed,setElapsed] = useState(0);
  const switchStart = useRef(0);
  const assessmentSequence = useRef(0);
  const modelOperation = useRef(0);
  useEffect(() => {
    if (!loadingModel) return;
    const timer = window.setInterval(() => setElapsed(Math.floor((performance.now()-switchStart.current)/1000)),1000);
    return () => window.clearInterval(timer);
  }, [loadingModel]);
  useEffect(() => {
    if (setup) {
      setSection(setup);
      if (setup==='local') setVisitedLocal(true);
    }
  },[setup]);
  function refreshFitInBackground() {
    const sequence=++assessmentSequence.current;
    void fetchAssessment().then(value => {
      if (sequence===assessmentSequence.current) setAssessment(value);
    }).catch(() => { if (sequence===assessmentSequence.current) setAssessment(null); });
  }
  const [accelBackends, setAccelBackends] = useState<AccelerationBackend[]>([]);
  const [config, setConfig] = useState<ModelConfig | null>(null);
  const modelConfigDefaults = useRef<ModelConfig | null>(null);
  const modelConfigProfiles = useRef<Record<string, ModelConfig>>({});
  const acceptedAdapters = useRef<Record<string, AdapterIdentity>>({});
  const [loading, setLoading] = useState(true);
  const [runtimeConfig, setRuntimeConfig] = useState<ModelConfig | null>(null);
  // Only populated from the backend's completed StartReport. `getModelConfig`
  // returns defaults/requested settings and must never be presented as the
  // configuration actually admitted by SmartDeploy.
  const [activeRuntimeConfig, setActiveRuntimeConfig] = useState<ModelConfig | null>(null);
  const [activeStartReport, setActiveStartReport] = useState<StartReport | null>(null);
  const [statusObserved, setStatusObserved] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshingModels, setRefreshingModels] = useState(false);
  const [healthNotice, setHealthNotice] = useState<string | null>(null);
  const [userModelPath, setUserModelPath] = useState('');
  const [copyToVault, setCopyToVault] = useState(true);
  const [userModelBusy, setUserModelBusy] = useState(false);
  const [userModelNote, setUserModelNote] = useState('');
  const selectionRef = useRef(selectedModelPath);
  selectionRef.current = selectedModelPath;
  const [policy,setPolicy]=useState<{mode:string;connected:string[];held:number;spent:number;limit:number}|null>(null);
  const [busyPolicy,setBusyPolicy]=useState(false);
  const inspectPolicy=async (revoke:string|null=null)=>{
    setBusyPolicy(true);setPolicy(null);setLocalNote('');
    try{setPolicy(await reviewIpc<NonNullable<typeof policy>>('review_local_routing',{revoke}));}
    catch(err){setLocalNote(String(err))}finally{setBusyPolicy(false)}
  };
  const [localNote,setLocalNote]=useState('');
  const [error, setError] = useState<string | null>(null);
  const [securityLevel, setSecurityLevel] = useState<SecurityLevel>('STANDARD');
  const [vaultRoot, setVaultRoot] = useState<string>('');
  const [cacheStatus, setCacheStatus] = useState<ModelCacheStatus | null>(null);
  const [stagingCache, setStagingCache] = useState(false);
  // Universal-adaptive context derivation for the selected model + current
  // request. Null until a model is selected; unverified stays honest.
  // Host-cache status per card: the local lane serves from <sha>.gguf inside
  // the host cache, so "which model is actually running" needs the digest
  // alias path of every card, not just the selected one (owner 2026-10-13:
  // the card must say which model is loaded and active, not only "Unknown").
  const [cardCache, setCardCache] = useState<Record<string, ModelCacheStatus | null>>({});
  useEffect(() => {
    if (!activeStartReport) return;
    const model = models.find(item => sameModelPath(item.path, activeStartReport.requested_model_path));
    if (!model) return;
    // Only a staged (digest-verified) cache entry can stand in for this
    // inventory path. A stale cached_path is not an accepted alias.
    const cache = cardCache[model.path];
    const adapter = acceptedAdapterForModel(activeStartReport, model.path,
      cache?.staged ? cache.cached_path : undefined);
    if (adapter === undefined) return;
    if (adapter) acceptedAdapters.current[model.path] = adapter;
    else delete acceptedAdapters.current[model.path];
  }, [activeStartReport, models, cardCache]);
  // Universal-adaptive context derivation for the selected model + current
  // request. Null until a model is selected; unverified stays honest.
  const [contextBudget, setContextBudget] = useState<ContextBudget | null>(null);
  // Honest fallback notice: shown when Load Model was asked for one tier but
  // the native admission started a smaller fitting tier instead (or when the
  // boot lane did). Cleared on the next manual action.
  const [fallbackNotice, setFallbackNotice] = useState<string | null>(null);

  useEffect(() => {
    if (!visitedLocal) return;
    let current=true;
    async function load() {
      try {
        // Detect vault root from USB pendrive, not hardcoded path
        const vaultInfo = await tauriApi.detectVault();
        if (!current) return;
        const isLocal = vaultInfo.storage_kind === 'local';
        setLocalInstall(isLocal);
        const vaultRoot = vaultInfo.detected ? vaultInfo.vault_root : '';
        setVaultRoot(vaultRoot);
        // The hardware report is advisory. Native admission still runs on every launch.
        const [modelList, status, modelConfig, secLevel] = await Promise.all([
          tauriApi.listModels(vaultRoot),
          tauriApi.getModelStatus(),
          tauriApi.getModelConfig(),
          tauriApi.getSecurityLevel(),
        ]);
        if (!current) return;
        setModels(modelList);
        setCardCache({});
        let cacheMap: Record<string, ModelCacheStatus | null> = {}; if (vaultRoot) { const entries = await Promise.all(modelList.map(async m => ({ path: m.path, status: await tauriApi.modelCacheStatus(m.path, vaultRoot).catch(() => null) }))); if (!current) return; cacheMap = Object.fromEntries(entries.map(e => [e.path, e.status])); setCardCache(cacheMap); }
        void tauriApi.detectAcceleration().then(rows => { if (current) setAccelBackends(rows); }).catch(()=>{});
        if (isLocal) refreshFitInBackground();
        setModelStatus(status);
        setStatusObserved(true);
        void tauriApi.getStartupStatus()
          // StartupStatus is declaration-merged in tauri.ts; the backend
          // serializes `phase` (startup.rs), so read that first.
          .then(boot => { if (boot) setGatePhase(boot.phase); })
          .catch(() => undefined);
        setConfig(modelConfig);
        modelConfigDefaults.current = modelConfig;
        setRuntimeConfig(modelConfig);
        // get_model_config is the RAM-stepped DEFAULTS (its model_path is
        // always empty). The identity of what is actually serving lives in
        // the backend start report where that lane writes one (local lane);
        // on the legacy drive lane no start report is written, so fall back
        // to the live server's health identity. Either way the pill names
        // the running model and the right card gets its badge (owner
        // 2026-10-13: "which one is currently loaded" / 2026-10-20 legacy).
        let runningModelPath: string | null = null;
        if (status === 'LOADED' || status === 'GENERATING') {
          const report = await tauriApi.getStartReport().catch(() => null);
          setActiveStartReport(report?.started_config?.model_path ? report : null);
          setActiveRuntimeConfig(report?.started_config?.model_path ? report.started_config : null);
          if (report?.started_config?.model_path) {
            runningModelPath = report.started_config.model_path;
            setRuntimeConfig(report.started_config);
          } else {
            runningModelPath = await adoptServingIdentityFromHealth(modelList, () => true, (modelPath, mmprojPath) =>
              setRuntimeConfig({ ...modelConfig, model_path: modelPath, mmproj_path: mmprojPath }), cacheMap);
          }
        } else {
          setActiveStartReport(null);
          setActiveRuntimeConfig(null);
        }
        setSecurityLevel(secLevel);

        // Bind an untouched picker to the verified running model. Only default
        // to the first available card when no resident identity is known.
        if (modelList.length > 0) { if (runningModelPath) { const running = modelList.find(m => sameModelPath(m.path, runningModelPath!)); if (running) { setSelectedModelPath(running.path); setConfig({ ...modelConfig, model_path: running.path, mmproj_path: running.mmproj_path }); } else { setHealthNotice("Checking the running model identity before selecting a default."); } } else if (status === "NOT_LOADED") { const first = modelList.find(m => m.available && chatSelectable(m)) ?? modelList.find(chatSelectable); if (first) { setSelectedModelPath(first.path); setConfig({ ...modelConfig, model_path: first.path, mmproj_path: first.mmproj_path }); } } else if (!selectedModelPath) { setHealthNotice("Checking the running model identity before selecting a default."); } }
      } catch (e: any) {
        setError(e?.message || 'Failed to load model info');
      } finally {
        if (current) setLoading(false);
      }
    }
    void load();
    return () => { current=false; assessmentSequence.current++; };
  }, [visitedLocal]);

  // Follow automatic loading so the initial status cannot leave this panel
  // stuck on a spinner after the native server has finished loading.
  useEffect(() => {
    if (modelStatus !== 'LOADING' || loadingModel) return;
    let active = true;
    const interval = window.setInterval(() => {
      void Promise.all([tauriApi.getModelStatus(), tauriApi.getModelConfig()]).then(async ([status, runtime]) => {
        if (!active) return;
        setModelStatus(status);
        if (status === 'LOADED' || status === 'GENERATING') {
          // Auto-start finished behind this page: adopt the real serving
          // identity from the backend start report (same reason as above),
          // or from the live server when the lane writes no report.
          const report = await tauriApi.getStartReport().catch(() => null);
          if (active) setActiveStartReport(report?.started_config?.model_path ? report : null);
          if (active) setActiveRuntimeConfig(report?.started_config?.model_path ? report.started_config : null);
          if (active && report?.started_config?.model_path) setRuntimeConfig(report.started_config);
          else {
            void adoptServingIdentityFromHealth(models, () => active, (modelPath, mmprojPath) =>
              setRuntimeConfig({ ...runtime, model_path: modelPath, mmproj_path: mmprojPath }));
          }
        } else {
          setActiveRuntimeConfig(null);
          setActiveStartReport(null);
          setRuntimeConfig(runtime);
        }
      }).catch(() => undefined);
    }, 1000);
    return () => { active = false; window.clearInterval(interval); };
  }, [modelStatus, loadingModel, models]);

  // Catch-all: whenever the panel believes the model is served but holds no
  // identity for it (get_model_config never carries the serving path), fetch
  // the backend start report and adopt the real serving config. While a
  // server is believed up, a quiet reconciler re-checks the backend start
  // report on an interval — not only when deps change. A stop→load model
  // swap produces status transitions (NOT_LOADED -> LOADING -> LOADED) that
  // a page which was already showing LOADED can miss entirely (no polling
  // lane runs while LOADED), and then this pane would keep whatever
  // identity it latched at mount — the boot-time 12B — while a 27B is
  // explicitly loaded and serving, or just a bare anonymous LOADED
  // (owner-caught twice, 2026-10-13 and 2026-10-20). The reconciler makes
  // the pane follow the serving truth; divergence heals within one tick.
  useEffect(() => {
    if (modelStatus !== 'LOADED' && modelStatus !== 'GENERATING') return;
    let active = true;
    const reconcile = async () => {
      const [status, report] = await Promise.all([
        tauriApi.getModelStatus().catch(() => null),
        tauriApi.getStartReport().catch(() => null),
      ]);
      if (!active || !status) return;
      setStatusObserved(true);
      setModelStatus(status);
      if (status !== 'LOADED' && status !== 'GENERATING') {
        setActiveRuntimeConfig(null);
        setActiveStartReport(null);
        return; // swap in progress
      }
      const serving = report?.started_config;
      if (serving?.model_path) {
        setActiveStartReport(report);
        setActiveRuntimeConfig(serving);
        setRuntimeConfig(prev => {
          const already = prev?.model_path &&
            sameModelPath(prev.model_path, serving.model_path);
          return already ? prev : serving;
        });
      } else {
        setActiveStartReport(null);
        setActiveRuntimeConfig(null);
        // Some supported launch lanes do not emit a start report. In that
        // case keep the displayed serving identity tied to the live server,
        // rather than leaving a stale model badge after an external swap.
        void adoptServingIdentityFromHealth(models, () => active,
          (modelPath, mmprojPath) => setRuntimeConfig(prev => rebindRuntimeToModel(prev, modelPath, mmprojPath)));
      }
    };
    void reconcile();
    const interval = window.setInterval(() => { void reconcile(); }, 3000);
    return () => { active = false; window.clearInterval(interval); };
  }, [modelStatus, models]);

  // The boot chain can bring the model up with no ModelManager lane running
  // (this page opened before unlock finished, or the model loaded while
  // another view was open). While this panel says nothing is serving, follow
  // the real status quietly and adopt the start report the moment a server
  // appears. Manual states (LOADING/ERROR) are left to their own flows.
  useEffect(() => {
    if (modelStatus === 'LOADED' || modelStatus === 'GENERATING' || modelStatus === 'LOADING') return;
    let active = true;
    const interval = window.setInterval(() => {
      void tauriApi.getModelStatus().then(async status => {
        if (!active || (status !== 'LOADED' && status !== 'GENERATING' && status !== 'LOADING')) return;
        setModelStatus(status);
        setStatusObserved(true);
        const report = await tauriApi.getStartReport().catch(() => null);
        if (active) setActiveStartReport(report?.started_config?.model_path ? report : null);
        if (active) setActiveRuntimeConfig(report?.started_config?.model_path ? report.started_config : null);
        if (active && report?.started_config?.model_path) setRuntimeConfig(report.started_config);
        else void adoptServingIdentityFromHealth(models, () => active,
          (modelPath, mmprojPath) => setRuntimeConfig(prev => rebindRuntimeToModel(prev, modelPath, mmprojPath)));
      }).catch(() => undefined);
    }, 2000);
    return () => { active = false; window.clearInterval(interval); };
  }, [modelStatus, models]);

  // Gate-follow effect (2026-11-12 cure): while this pane says NOT_LOADED,
  // poll the startup coordinator every second so (a) the chip can render
  // WHY the model has not started (the asset verification gate is still
  // running), and (b) the pane flips to LOADING the instant the gate
  // releases model boot — the model lane advances under a pane that held
  // NOT_LOADED at open and no other polling lane runs in that state. The
  // phase snapshot also lets a fresh open show the current gate wording on
  // the very first paint instead of one poll's-worth of bare NOT_LOADED.
  useEffect(() => {
    if (modelStatus !== 'NOT_LOADED') return;
    let active = true;
    const follow = async () => {
      const [boot, status] = await Promise.all([
        tauriApi.getStartupStatus().catch(() => null),
        tauriApi.getModelStatus().catch(() => null),
      ]);
      if (!active) return;
      if (boot) setGatePhase(boot.phase);
      if (status === null || status === undefined) return;
      if (status === 'LOADING') {
        setModelStatus('LOADING');
        setStatusObserved(true);
      } else if (status === 'LOADED' || status === 'GENERATING') {
        setModelStatus(status);
        setStatusObserved(true);
      }
    };
    void follow();
    const interval = window.setInterval(() => { void follow(); }, 1000);
    return () => { active = false; window.clearInterval(interval); };
  }, [modelStatus]);

  // Derive the budget the server launcher will actually apply, so the panel
  // states the granted context and every clamp reason before a session starts.
  useEffect(() => {
    if (!selectedModelPath || !config) { setContextBudget(null); return; }
    let active = true;
    tauriApi
      .getContextBudget(selectedModelPath, config.context_size, config.cache_type_k, config.cache_type_v)
      .then(budget => { if (active) setContextBudget(budget); })
      .catch(() => { if (active) setContextBudget(null); });
    return () => { active = false; };
  }, [selectedModelPath, config, vaultRoot]);

  // Probe the host-disk model cache for the selected model. Cheap on purpose:
  // the backend only reads the manifest and stats two files, never hashes
  // the multi-GB model.
  useEffect(() => {
    let cancelled = false;
    setCacheStatus(null);
    if (!selectedModelPath || !vaultRoot) return;
    void tauriApi
      .modelCacheStatus(selectedModelPath, vaultRoot)
      .then(status => {
        if (!cancelled) setCacheStatus(status);
      })
      .catch(() => {
        // No manifest hash for this model (or no cache yet) — not an error
        // worth displacing real errors for; just show as unstaged.
        if (!cancelled) setCacheStatus(null);
      });
    return () => {
      cancelled = true;
    };
  }, [selectedModelPath, vaultRoot]);

  const stageToHostCache = async () => {
    if (!selectedModelPath || !vaultRoot) return;
    const stagedPath = selectedModelPath;
    setStagingCache(true);
    setError(null);
    try {
      const status = await tauriApi.stageModelCache(selectedModelPath, vaultRoot);
      if (selectionRef.current === stagedPath) setCacheStatus(status);
    } catch (e: any) {
      setError(e?.message || 'Failed to stage the model to the host cache');
    } finally {
      setStagingCache(false);
    }
  };

  const bestBackend = accelBackends[0];
  // The startup phases in which the model has genuinely not STARTED yet
  // because the asset gate is still ahead of it (2026-11-12 cure). Once the
  // gate releases model boot the lane itself reads LOADING/LOADED, so these
  // phases only matter in the NOT_LOADED lane this pane follows while
  // booting.
  const GATE_PHASES: StartupPhase[] = ['WAITING_FOR_PAI', 'VALIDATING_PAI', 'CHECKING_ASSETS', 'WAITING_FOR_UNLOCK', 'UNLOCKING', 'SCANNING_HOST', 'SELECTING_BACKEND'];
  const gateWaiting = modelStatus === 'NOT_LOADED' && !!gatePhase && (GATE_PHASES as string[]).includes(gatePhase);
  // Owner directive: the header must say WHICH model is loaded and working,
  // like the classic UnoOne pill but with the model name. The running
  // server's model_path is compared against BOTH card paths — the card's own
  // path and its digest-verified host-cache alias — with separator/case
  // normalization, because llama launches with whatever separators the boot
  // chain produced (direct path or cached alias) and a byte-exact compare
  // silently missed the live server on mixed separators.
  const runningPath = (modelStatus === 'LOADED' || modelStatus === 'LOADING' || modelStatus === 'GENERATING')
    ? runtimeConfig?.model_path ?? null : null;
  const runningModel = runningPath
    ? models.find(m => [m.path, cardCache[m.path]?.staged ? cardCache[m.path]?.cached_path : null]
      .some(candidate => typeof candidate === 'string' && sameModelPath(candidate, runningPath))) ?? null
    : null;
  const modelLoadInProgress = modelStatus === 'LOADING' || loadingModel;
  const loadingTargetModel = modelLoadInProgress
    ? models.find(model => sameModelPath(model.path, selectedModelPath)) ?? null
    : null;
  const selectedModel = models.find(model => sameModelPath(model.path, selectedModelPath)) ?? null;
  const selectModel = (path: string) => {
    if (path === selectedModelPath) return;
    if (selectedModelPath && config) modelConfigProfiles.current[selectedModelPath] = { ...config };
    const profile = modelConfigProfiles.current[path] ?? modelConfigDefaults.current ?? config;
    setSelectedModelPath(path);
    setCacheStatus(null);
    if (profile) {
      // Each model gets its own requested context/cache profile. A smaller
      // context admitted for a previous large model must not become the next
      // model's request; SmartDeploy re-runs admission for this artifact.
      setConfig({
        ...profile,
        model_path: path,
        mmproj_path: selectedProjector(models.find(model => model.path === path), modelConfigProfiles.current[path]),
      });
    }
  };
  const refreshModelInventory = async (preferred?: ModelInfo) => {
    setRefreshingModels(true);
    setAssessment(null);
    try {
      assessmentSequence.current++;
      const assessmentPromise = localInstall ? fetchAssessment().catch(() => null) : Promise.resolve(null);
      const vaultInfo = await tauriApi.detectVault();
      const root = vaultInfo.detected ? vaultInfo.vault_root : '';
      if (!root) throw new Error('Unlock UnoOne storage before refreshing available models.');
      const [modelList, assessment] = await Promise.all([
        tauriApi.listModels(root),
        assessmentPromise,
      ]);
      setVaultRoot(root);
      setModels(modelList);
      const isLocal = vaultInfo.storage_kind === 'local';
      setLocalInstall(isLocal);
      if (isLocal) setAssessment(assessment);
      setCardCache({});
      const selected = selectionRef.current;
      const current = modelList.find(model => model.path === selected && chatSelectable(model));
      const choice = preferred && modelList.find(m => sameModelPath(m.path, preferred.path) && m.available && chatSelectable(m));
      if (choice) {
        setSelectedModelPath(choice.path);
        setCacheStatus(null);
        setConfig(prev => prev && ({ ...(modelConfigProfiles.current[choice.path] ?? modelConfigDefaults.current ?? prev),
          model_path: choice.path, mmproj_path: selectedProjector(choice, modelConfigProfiles.current[choice.path]) }));
      } else if (!current) {
        setSelectedModelPath('');
        setCacheStatus(null);
      } else {
        setConfig(prev => prev && prev.model_path === selected
          ? { ...prev, mmproj_path: selectedProjector(current, prev) } : prev);
        void tauriApi.modelCacheStatus(selected, root)
          .then(setCacheStatus)
          .catch(() => setCacheStatus(null));
      }
      void Promise.all(modelList.map(async model => ({
        path: model.path,
        status: await tauriApi.modelCacheStatus(model.path, root).catch(() => null),
      })))
        .then(entries => setCardCache(Object.fromEntries(entries.map(entry => [entry.path, entry.status]))))
        .catch(() => undefined);
      setError(null);
    } catch (e: unknown) {
      setError(`Could not refresh available models: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setRefreshingModels(false);
    }
  };
  const addUserModel = async () => {
    const path = userModelPath.trim();
    if (!path) {
      setUserModelNote('Enter a GGUF file or folder path.');
      return;
    }
    setUserModelBusy(true);
    setUserModelNote('');
    try {
      const added = await reviewIpc<ModelInfo[]>('register_user_model', { path, copyToVault: Boolean(localInstall && copyToVault) });
      setUserModelNote(`Added ${added.length} model${added.length === 1 ? '' : 's'} to SmartDeploy.`);
      setUserModelPath('');
      await refreshModelInventory(added.find(chatSelectable));
    } catch (e: unknown) {
      setUserModelNote(e instanceof Error ? e.message : String(e));
    } finally {
      setUserModelBusy(false);
    }
  };
  const refreshObservations = async () => {
    const path = selectedModelPath;
    const operation = modelOperation.current;
    setRefreshing(true);
    try {
      const [status, runtime, report, modelList, cache] = await Promise.all([
        tauriApi.getModelStatus(), tauriApi.getModelConfig(),
        tauriApi.getStartReport().catch(() => null),
        tauriApi.listModels(vaultRoot),
        path && vaultRoot ? tauriApi.modelCacheStatus(path, vaultRoot).catch(() => null) : Promise.resolve(null),
      ]);
      if (operation !== modelOperation.current) return;
      setModelStatus(status);
      setStatusObserved(true);
      const reportedActive = (status === 'LOADED' || status === 'GENERATING') && report?.started_config?.model_path
        ? report.started_config : null;
      setActiveStartReport(reportedActive ? report : null);
      setActiveRuntimeConfig(reportedActive);
      setRuntimeConfig(reportedActive ?? runtime);
      setModels(modelList);
      let cacheMap: Record<string, ModelCacheStatus | null> = {}; if (vaultRoot) { const entries = await Promise.all(modelList.map(async m => ({ path: m.path, status: await tauriApi.modelCacheStatus(m.path, vaultRoot).catch(() => null) }))); cacheMap = Object.fromEntries(entries.map(e => [e.path, e.status])); setCardCache(cacheMap); }
      if (selectionRef.current === path) setCacheStatus(cache);
      setError(null);
    } catch (e: unknown) {
      setError(`Could not refresh observations: ${e instanceof Error ? e.message : String(e)}`);
    } finally { setRefreshing(false); }
  };


  // Display only native choices that still identify one present inventory entry.
  // Neither file size nor a passing smoke test is a qualification signal.
  const suggestions = localInstall ? modelChoices(assessment).flatMap(({ choice, report }) => {
    const matches = models.filter(m => sameModelPath(m.path, report.path));
    if (matches.length !== 1 || !matches[0].available || !chatSelectable(matches[0])) return [];
    return [{ choice, report, item: matches[0] }];
  }) : [];
  const selected = models.find(m => m.path === selectedModelPath && chatSelectable(m));
  const [preferenceRevision, setPreferenceRevision] = useState(0);
  const loadSelected = async (remember: boolean, installed?: ModelInfo) => {
    const selected = installed ?? models.find(m => m.path === selectionRef.current && chatSelectable(m));
    const selectedModelPath = selected?.path;
    if (!config || !selectedModelPath) return;
    const operation = ++modelOperation.current;
    const incumbentRuntime = activeRuntimeConfig ?? runtimeConfig;
    const incumbentReport = activeStartReport;
    switchStart.current=performance.now();
    setElapsed(0);
    setSwitchPhase('Checking storage');
    setLoadingModel(true);
    setModelStatus('LOADING');
    setError(null);
    setFallbackNotice(null);
    try {
      const vaultInfo = await tauriApi.detectVault();
      const vaultRoot = vaultInfo.detected ? vaultInfo.vault_root : '';
      if (!vaultRoot) {
        throw new Error('No UnoOne storage root detected. Unlock the local vault to load the model.');
      }

      window.dispatchEvent(new Event('unoone:model-manual-control'));
      // Keep the incumbent serving while the backend admits and
      // validates the replacement. The backend owns the atomic
      // switch and stops the old endpoint only after promotion.
      // The displayed cache status may belong to a previous selection.
      if (operation !== modelOperation.current) return;
      const projector = selectedProjector(selected, sameModelPath(config.model_path, selectedModelPath) ? config : undefined);
      const [selectedCache, hasProjector] = await Promise.all([
        tauriApi.modelCacheStatus(selectedModelPath, vaultRoot).catch(() => null),
        projector ? tauriApi.checkFileExists(projector) : Promise.resolve(false),
      ]);

      const acceptedAdapter = acceptedAdapters.current[selectedModelPath];
      const nextConfig: ModelConfig = {
        ...(installed ? modelConfigDefaults.current ?? config : config),
        // Adapter identity is per exact model; the editable request
        // still owns context/KV. The backend revalidates the pair.
        lora_adapter_path: acceptedAdapter?.lora_adapter_path,
        lora_adapter_sha256: acceptedAdapter?.lora_adapter_sha256,
        lora_base_sha256: acceptedAdapter?.lora_base_sha256,
        // Launch from the digest-verified host cache when the model
        // is staged there — same bytes (manifest sha256 key), read
        // from the host disk instead of the slow USB drive.
        model_path: selectedCache?.staged && selectedCache.cached_path
          ? selectedCache.cached_path
          : selectedModelPath,
        mmproj_path: hasProjector ? projector : undefined,
      };

      if (operation !== modelOperation.current) return;
      setSwitchPhase('Validating and starting model');
      await tauriApi.startModelServer(nextConfig, vaultRoot);
      if (operation !== modelOperation.current) return;
      setSwitchPhase('Checking runtime');
      const [health,startReport] = await Promise.all([
        tauriApi.checkModelHealth(), tauriApi.getStartReport().catch(() => null),
      ]);
      if (operation !== modelOperation.current) return;
      if (!health.model_id) throw new Error('The loaded model has no verified identity.');
      if (localInstall && health.embedding_ready) {
        window.dispatchEvent(new Event('unoone:local-pair-ready'));
      }
      if (localInstall) window.dispatchEvent(new Event('unoone:local-chat-ready'));
      setModelStatus('LOADED');
      // Keep launch-only paths and admitted settings out of editable profiles.
      // selectModel snapshots the latest edits when the user switches.
      setRuntimeConfig(nextConfig);
      // Adoption rule: the backend, not the click, decides what runs.
      // If admission fell back, adopt the started config for the
      // settings panel and say plainly which tier runs now.
      if (operation !== modelOperation.current) return;
      setActiveStartReport(startReport?.started_config?.model_path ? startReport : null);
      setActiveRuntimeConfig(startReport?.started_config?.model_path ? startReport.started_config : null);
      if (startReport?.started_config?.model_path) setRuntimeConfig(startReport.started_config);
      if (startReport?.fallback && startReport.started_config) {
        setRuntimeConfig(startReport.started_config);
        setFallbackNotice(startReport.note);
      } else if (startReport?.note) {
        // Same-tier no-op: the click was recognized, nothing
        // restarted — say so instead of leaving silence.
        setFallbackNotice(startReport.note);
      } else if (startReport) {
        setFallbackNotice(null);
      }
      if (localInstall) refreshFitInBackground();
      if (remember && localInstall && selected?.user_provided && startReport && !startReport.fallback &&
          startReport.started_config?.model_path && sameModelPath(startReport.started_config.model_path, nextConfig.model_path)) {
        try {
          await reviewIpc('local_startup_preference', { vaultRoot, enabled: true, expectedModelPath: selectedModelPath });
          setPreferenceRevision(value => value + 1);
        } catch (error) {
          setError('Model loaded, but automatic startup could not be saved. ' + String(error));
        }
      }
    } catch (e: unknown) {
      if (operation === modelOperation.current) {
        setError(e instanceof Error ? e.message : String(e));
        const [statusResult, healthResult, reportResult] = await Promise.allSettled([
          tauriApi.getModelStatus(),
          tauriApi.checkModelHealth(),
          tauriApi.getStartReport(),
        ]);
        if (operation !== modelOperation.current) return;
        const liveStatus = statusResult.status === 'fulfilled' ? statusResult.value : 'ERROR';
        const health = healthResult.status === 'fulfilled' ? healthResult.value : null;
        const liveReport = reportResult.status === 'fulfilled' ? reportResult.value : null;
        const healthPath = typeof health?.model_id === 'string' ? health.model_id : undefined;
        const serving = (liveStatus === 'LOADED' || liveStatus === 'GENERATING') && !!healthPath;
        setStatusObserved(true);
        if (serving && healthPath) {
          const reportMatchesHealth = (report: StartReport | null | undefined) => !!report
            && [report.started_model_path, report.started_config?.model_path]
              .some(path => !!path && sameModelPath(path, healthPath));
          const matchedReport = reportMatchesHealth(liveReport)
            ? liveReport
            : reportMatchesHealth(incumbentReport) ? incumbentReport : null;
          const matchedConfig = matchedReport?.started_config
            ?? (incumbentRuntime?.model_path && sameModelPath(incumbentRuntime.model_path, healthPath)
              ? incumbentRuntime : null);
          setModelStatus(liveStatus);
          setActiveStartReport(matchedReport);
          setActiveRuntimeConfig(matchedConfig);
          if (matchedConfig) setRuntimeConfig(matchedConfig);
          else setHealthNotice(`A model is healthy at ${healthPath}, but its serving configuration could not be matched to the verified start report.`);
        } else {
          setModelStatus('ERROR');
          setActiveStartReport(null);
          setActiveRuntimeConfig(null);
        }
      }
    } finally {
      if (operation === modelOperation.current) setLoadingModel(false);
    }
  };
  const selectionReport = localReports.find(r => r.path === selectedModelPath);
  const available = models.some(m => m.available);
  const titles = {
    LIGHTER_FOOTPRINT: 'Lightweight', QUALIFIED_FIT: 'Best qualified fit',
    LIGHTEST_AND_QUALIFIED: 'Lightweight & best qualified fit',
  };
  const labels = {
    QUALIFIED: 'Signed qualification', QUALIFIED_WITH_LIMITS: 'Signed qualification with limits',
    WORKS_HERE_NOT_QUALIFIED: 'Tested here · not qualified',
    FITS_UNTESTED_NOT_QUALIFIED: 'Estimate only · untested, not qualified',
  };

  return (
    <div className="model-manager">
      <div className="main-header">
        <h2>Model Manager</h2>
        <div className="main-header-actions">
          {onBackToChat && <button type="button" className="btn btn-secondary btn-sm" onClick={onBackToChat}>Back to chat</button>}
          <span role="status" style={{
            padding: '4px 12px',
            borderRadius: '4px',
            fontSize: '11px',
            fontWeight: 700,
            background: modelStatus === 'LOADED' ? 'var(--success-bg)' :
                        (modelStatus === 'LOADING' || gateWaiting) ? 'var(--warning-bg)' :
                        modelStatus === 'ERROR' ? 'var(--danger-bg)' : 'var(--bg-tertiary)',
            color: modelStatus === 'LOADED' ? 'var(--success)' :
                   (modelStatus === 'LOADING' || gateWaiting) ? 'var(--warning)' :
                   modelStatus === 'ERROR' ? 'var(--danger)' : 'var(--text-muted)',
          }}>
            {statusObserved
              ? (modelStatus === 'LOADING'
                  ? `LOADING · target ${loadingTargetModel?.name ?? 'model'}${runningModel && loadingTargetModel && !sameModelPath(runningModel.path, loadingTargetModel.path) ? ` · current ${runningModel.name} still serving` : ''}`
                  : runningModel
                    ? `${modelStatus} · ${runningModel.name}${runtimeConfig?.lora_adapter_sha256 ? ' · LoRA adapter active' : ''}`
                  : gateWaiting
                    ? `WAITING — ${startupPhaseLabel(gatePhase)}`
                    : modelStatus)
              : '…'}
          </span>
        </div>
      </div>

      <nav className="manager-switch" aria-label="Model settings">
        <button type="button" aria-pressed={section==='local'} onClick={()=>{setVisitedLocal(true);setSection('local');}}>Local models</button>
        <button type="button" aria-pressed={section==='providers'} onClick={()=>setSection('providers')}>Providers &amp; routing</button>
      </nav>
      <div className="main-body manager-content">
        <div hidden={section!=='providers'} className="manager-provider">
        {smartBridgeUi || labControls ? <SmartBridgePanel openSetup={section === 'providers'} /> : <section aria-label="Local routing"><p>SmartBridge · local controls. External inference is not enabled in this release. Removing a connection does not switch your saved mode.</p><p>Restored a Vault that used Cloud or Hybrid? Switch to Local only to use private chat and Skills.</p>
          <button className="btn btn-secondary" disabled={busyPolicy} onClick={()=>{setBusyPolicy(true);void tauriApi.chooseLocalOnly().then(note=>{setPolicy(null);setLocalNote(note)}).catch(e=>setLocalNote(String(e))).finally(()=>setBusyPolicy(false))}}>Choose Local only</button>
          <button className="btn btn-secondary" disabled={busyPolicy} onClick={()=>void inspectPolicy()}>Review saved routing</button>
          {policy && <div>Saved mode: {policy.mode}. Budget in micro-USD: {policy.limit} · spent: {policy.spent} · unresolved: {policy.held}.
           {policy.connected.map(p=><button key={p} className="btn btn-secondary" disabled={busyPolicy} onClick={()=>void inspectPolicy(p)}>Remove local {p} connection</button>)}</div>}
          <span role="status">{localNote}</span></section>}
        </div>
        <div hidden={section!=='local'}>
        {localInstall && vaultRoot && <SmartDeploy key={vaultRoot}
          busy={settingUp || loading || !config || modelLoadInProgress || refreshingModels || userModelBusy}
          setBusy={setSettingUp} runtimeRevision={runtimeNote}
          onProviders={() => setSection('providers')}
          onRefresh={() => refreshModelInventory()}
          onInstalled={async (model, remember) => {
            await refreshModelInventory(model);
            await tauriApi.detectAcceleration().then(setAccelBackends).catch(() => {});
            await loadSelected(remember, model);
          }} />}
        {localInstall && vaultRoot && <details className="model-start" aria-labelledby="runtime-setup-title">
          <summary id="runtime-setup-title">Already have a GGUF? Install or verify the CPU runtime separately</summary>
          <p>For local chat, install llama.cpp once, then add a GGUF model below. Setup checks for the b13171 CPU ZIP next to UnoOne Power first. Otherwise it downloads 25 MB from GitHub. It verifies the archive before installation.</p>
          <button className="btn btn-secondary" disabled={settingUp || modelLoadInProgress} onClick={async () => {
            setSettingUp(true);
            setRuntimeNote('Checking the runtime package…');
            try {
              setRuntimeNote(await reviewIpc<string>('install_cpu_runtime', {}));
              await tauriApi.detectAcceleration().then(setAccelBackends).catch(() => {});
            }
            catch (error) { setRuntimeNote(String(error)); }
            finally { setSettingUp(false); }
          }}>{settingUp ? 'Setting up…' : 'Install or verify CPU runtime'}</button>
          <p role="status">{runtimeNote}</p>
        </details>}
        {loading ? <p role="status">Reading local model inventory…</p> : <>
        <section className="model-start" aria-labelledby="model-start-title">
          <h3 id="model-start-title">{available ? 'Choose a model for chat' : !config ? 'Check model setup' : 'Add a model to get started'}</h3>
          {available ? (
            <label className="manager-pick">Local model
              <select value={selectedModelPath} disabled={settingUp || modelLoadInProgress || refreshingModels || stagingCache}
                onChange={e=>selectModel(e.target.value)}>
                {!selected && <option value="">Choose a model</option>}
                {models.filter(chatSelectable).map(m=><option key={m.path} value={m.path} disabled={!m.available}>
                  {m.name}{m.path===runningModel?.path?' · Running':!m.available?' · Missing':''}
                </option>)}
              </select>
            </label>
          ) : !config ? (
            <p>Model information is unavailable. Check your storage connection and unlock the vault before retrying.</p>
          ) : (
            <p>{localInstall && 'Choose a model with SmartDeploy above. '}If you already have a GGUF file, follow the steps under Available Models, then refresh.</p>
          )}
          {available && localInstall && <details className="manager-tips"><summary>Device recommendations</summary>
          {suggestions.length > 0 && (
            <div className="model-options" role="group" aria-label="SmartDeploy suggestions">
              {suggestions.map(({ choice, report, item }) => (
                <button type="button" key={report.id} aria-pressed={selectedModelPath === item.path}
                  disabled={modelLoadInProgress || stagingCache || refreshingModels}
                  onClick={() => selectModel(item.path)}>
                  <strong>{titles[choice.role]}{selectedModelPath === item.path && ' ✓'}</strong>
                  {choice.role === 'LIGHTER_FOOTPRINT' ? 'Lowest estimated free RAM needed.'
                    : choice.role === 'QUALIFIED_FIT' ? 'Prioritizes signed approval, then more context.'
                    : 'One file covers both choices: lowest estimated RAM and a signed fit.'}
                  <span className="model-evidence">{item.name}</span>
                  {labels[choice.evidence]}<br />
                  {report.required_available_bytes != null && report.required_available_bytes > 0 &&
                    `≈ ${gib(report.required_available_bytes)} free RAM needed · `}
                  {report.context_tokens.toLocaleString()} tokens assessed
                </button>
              ))}
            </div>
          )}
          {localInstall && available && !refreshingModels && !suggestions.some(({ choice }) => choice.role !== 'LIGHTER_FOOTPRINT') && (
            <p>No signed fit to suggest from this list. Review the files below or refresh models.</p>
          )}
          </details>}
          {localInstall && models.length > 0 && (
            <details style={{ marginBottom: '12px', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)' }}>
              <summary style={{ cursor: 'pointer', padding: '10px 14px', fontSize: '13px', fontWeight: 600, color: 'var(--text-secondary)' }}>
                Model Fit — {models.length} local model{models.length === 1 ? '' : 's'}
              </summary>
              <div className="model-fit" aria-label="Model Fit" data-testid="model-fit-report" style={{ padding: '0 14px 12px' }}>
              {models.map(model => {
                const report = localReports.find(r => sameModelPath(r.path, model.path));
                if (!report) {
                  return (
                    <div key={model.path} className="model-fit-row">
                      <strong>{model.name}</strong> — Discovered user model
                      {model.file_size_gb > 0 && ` · weights ${model.file_size_gb.toFixed(1)} GB`}
                      {model.context_length > 0 && ` · ${model.context_length.toLocaleString()} ctx`}
                      <div className="model-fit-reasons">Load this model to pin its digest and run measured admission.</div>
                    </div>
                  );
                }
                return (
                  <div key={report.id} className="model-fit-row">
                    <strong>{report.id}</strong> — {report.label}
                    {report.weights_bytes != null && ` · weights ${gib(report.weights_bytes)}`}
                    {report.projector_bytes != null && report.projector_bytes > 0 && ` · projector ${gib(report.projector_bytes)}`}
                    {report.kv_estimate_bytes != null && ` · KV ${gib(report.kv_estimate_bytes)}`}
                    {report.required_available_bytes != null && ` · needs ${gib(report.required_available_bytes)} free`}
                    {report.available_ram_bytes != null && ` · available ${gib(report.available_ram_bytes)}`}
                    {report.context_tokens > 0 && ` · ${report.context_tokens.toLocaleString()} tokens`}
                    {report.reasons.length > 0 && <div className="model-fit-reasons">{report.reasons.join(' · ')}</div>}
                  </div>
                );
              })}
              </div>
            </details>
          )}
          {selected && <div role="status"><strong>Selected:</strong> {selected.name}{!selected.available && ' · Not found on disk'}</div>}
          {selectionReport && (selectionReport.outcome === 'REFUSED' || selectionReport.outcome === 'UNAVAILABLE' || selectionReport.outcome === 'ALLOWED_WITH_LIMITS') && (
            <p>{selectionReport.label} · {selectionReport.reasons.join(' · ')}</p>
          )}
          {loadingModel && <div className="manager-progress" role="status">
            <span className="spinner" aria-hidden="true" /> {switchPhase} · {elapsed}s
          </div>}
          {/* Actions */}
          <div id="model-actions">
            <button
              className="btn btn-primary"
              disabled={settingUp || !selected?.available || !config || refreshingModels || modelStatus === 'LOADING' || loadingModel}
              onClick={() => void loadSelected(false)}
            >
              {modelStatus === 'LOADING' || loadingModel ? 'Loading...' : (modelStatus === 'LOADED' || modelStatus === 'GENERATING') ? 'Switch model' : 'Load Model'}
            </button>
            {localInstall && selected?.user_provided && selected.available && (
              <button type="button" className="btn btn-secondary"
                disabled={!config || refreshingModels || modelLoadInProgress || settingUp}
                onClick={() => void loadSelected(true)}>
                Load and use at startup
              </button>
            )}

            <button
              className="btn btn-secondary"
              disabled={modelStatus !== 'LOADED' && modelStatus !== 'LOADING' && !loadingModel}
              onClick={async () => {
                setModelStatus('NOT_LOADED');
                setActiveRuntimeConfig(null);
                setActiveStartReport(null);
                const operation = ++modelOperation.current;
                setError(null);
                try {
                  window.dispatchEvent(new Event('unoone:model-manual-control'));
                  await tauriApi.stopModelServer();
                } catch (e: unknown) {
                  if (operation === modelOperation.current) {
                    setError(`Unload failed: ${e instanceof Error ? e.message : String(e)}`);
                    setModelStatus('ERROR');
                  }
                } finally {
                  if (operation === modelOperation.current) setLoadingModel(false);
                }
              }}
            >
              {loadingModel || modelStatus === 'LOADING' ? 'Cancel loading' : 'Unload Model'}
            </button>

            <button
              className="btn btn-secondary"
              onClick={async () => {
                setError(null);
                try {
                  const health = await tauriApi.checkModelHealth();
                  setHealthNotice(`Health response (not workflow qualification): ${JSON.stringify(health)}`);
                } catch (e: any) {
                  setHealthNotice(`Health check: ${e?.message || 'No inference backend responding'}`);
                }
              }}
            >
              Check Health
            </button>
          </div>

          {localInstall && vaultRoot && (
            <LocalModelStartup key={vaultRoot + preferenceRevision} vaultRoot={vaultRoot} canEnable={modelStatus === 'LOADED' && !loadingModel} />
          )}
          {healthNotice && <p role="status" style={{ fontSize: '12px', overflowWrap: 'anywhere' }}>{healthNotice}</p>}
          {fallbackNotice && (
            <div
              role="status"
              data-fallback-notice
              style={{
                marginBottom: '24px',
                padding: '12px',
                background: 'var(--accent-bg)',
                border: '1px solid var(--accent-border)',
                color: 'var(--text-primary)',
                borderRadius: 'var(--radius-sm)',
                fontSize: '13px',
                wordBreak: 'break-word',
              }}
            >
              {fallbackNotice}
            </div>
          )}
          {error && (
            <div
              role="alert"
              style={{
                marginBottom: '24px',
                padding: '12px',
                background: 'var(--error-bg)',
                color: 'var(--error-text)',
                borderRadius: 'var(--radius-sm)',
                fontSize: '13px',
                wordBreak: 'break-word',
              }}
            >
              {error}
              <button className="btn btn-secondary btn-sm" onClick={() => window.location.reload()} style={{ marginLeft: '12px' }}>Reload app</button>
            </div>
          )}

        </section>
        {localInstall && (
          <details style={{ marginBottom: '12px', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)' }} data-model-setup-details>
            <summary style={{ cursor: 'pointer', padding: '10px 14px', fontSize: '13px', fontWeight: 600, color: 'var(--text-secondary)' }}>
              Advanced · device details and publisher-managed chat and search
            </summary>
            {assessment?.catalog_state === 'VERIFIED' ? <ModelSetupWizard /> :
              <p>Managed chat and search requires a separate signed catalog. Use SmartDeploy above for local chat.</p>}
          </details>
        )}
        <details style={{ marginBottom: '24px', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)' }} data-readiness-details>
          <summary style={{ cursor: 'pointer', padding: '10px 14px', fontSize: '13px', fontWeight: 600, color: 'var(--text-secondary)' }}>
            Capability readiness — observations only
          </summary>
          <ModelReadinessPanel
            rows={modelReadiness(models.find(model => model.path === selectedModelPath), statusObserved ? modelStatus : null, runtimeConfig, cacheStatus)}
            refreshing={refreshing || loadingModel || stagingCache}
            onRefresh={() => { void refreshObservations(); }}
          />
        </details>
        {/* Available Models */}
        <details open={!available} style={{ marginBottom: '24px', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)' }}>
          <summary style={{ cursor: 'pointer', padding: '10px 14px', fontSize: '13px', fontWeight: 600, color: 'var(--text-secondary)', display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: '12px' }}>
            <span id="model-assets">Available Models ({models.length})</span>
            <button className="btn btn-secondary btn-sm" onClick={event => { event.preventDefault(); void refreshModelInventory(); }} disabled={refreshingModels || loadingModel || stagingCache}>
              {refreshingModels ? 'Refreshing…' : 'Refresh models'}
            </button>
          </summary>
          <div style={{ padding: '0 14px 14px' }}>
        <details style={{ marginBottom: '16px', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)' }}>
          <summary style={{ cursor: 'pointer', padding: '10px 14px', fontSize: '13px', fontWeight: 600, color: 'var(--text-secondary)' }}>
            Add a local model
          </summary>
          <div className="settings-row" style={{ flexDirection: 'column', alignItems: 'stretch', gap: '8px', padding: '0 14px 12px' }}>
            <div className="settings-row-desc">
              Choose a GGUF file or a folder of models. SmartDeploy checks hardware fit. The original files stay in place. Automatic startup is optional and requires a successful load.
            </div>
            <div style={{ display: 'flex', gap: '8px', flexWrap: 'wrap' }}>
              {localInstall && <label style={{ flexBasis: '100%' }}>
                <input type="checkbox" checked={copyToVault} disabled={userModelBusy}
                  onChange={event => setCopyToVault(event.target.checked)} />
                {' '}Copy models and vision files into Power’s private storage
                <div className="settings-row-desc">{copyToVault
                  ? 'Uses additional disk space. Model files are separate from encrypted notes. Keep Power open while copying.'
                  : 'Link files in place. Keep the original folder available when you open Power.'}</div>
              </label>}
              <input
                aria-label="Local model path"
                disabled={userModelBusy}
                value={userModelPath}
                onChange={event => setUserModelPath(event.target.value)}
                placeholder="C:\Models\my-model.gguf or a folder"
                style={{ minWidth: '280px', flex: 1 }}
              />
              <button type="button" className="btn btn-secondary btn-sm" disabled={userModelBusy || settingUp} onClick={() => void addUserModel()}>
                {userModelBusy ? (localInstall && copyToVault ? 'Copying and verifying…' : 'Adding…') : 'Add model'}
              </button>
            </div>
            {userModelBusy && localInstall && copyToVault &&
              <button type="button" className="btn btn-secondary" onClick={() => void reviewIpc('cancel_desktop_setup', {}).catch(e => setUserModelNote(String(e)))}>Cancel copy</button>}
            {userModelNote && <div role="status" style={{ fontSize: '12px' }}>{userModelNote}</div>}
          </div>
        </details>
        <div style={{ display: 'flex', flexDirection: 'column', gap: '8px', marginBottom: '24px' }}>
          {models.map(model => (
            <button type="button" aria-pressed={selectedModelPath === model.path}
              disabled={modelLoadInProgress || !chatSelectable(model)}
              title={model.artifact_role === 'projector' ? 'Vision projector artifacts must be paired with a compatible chat model.' : model.artifact_role === 'embedding_or_ranking' ? 'Embedding/ranking artifacts are not chat models. Use the embedding workflow.' : undefined}
              key={model.path}
              className="recording-item"
              style={{
                cursor: 'pointer',
                border: selectedModelPath === model.path ? '1px solid var(--accent)' : undefined,
                background: selectedModelPath === model.path ? 'var(--accent-bg)' : undefined,
              }}
              onClick={() => selectModel(model.path)}
            >
              <div className="recording-item-icon" style={{
                background: model.available ? 'var(--accent-bg)' : 'var(--danger-bg)',
                color: model.available ? 'var(--accent)' : 'var(--danger)',
              }}>
                <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                  <path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z" />
                  <polyline points="3.27 6.96 12 12.01 20.73 6.96" />
                  <line x1="12" y1="22.08" x2="12" y2="12" />
                </svg>
              </div>
              <div className="recording-item-info">
                <div className="recording-item-title">{model.name}</div>
                <div className="recording-item-meta">
                  {model.user_provided ? `User GGUF · ${model.quantization}` : model.quantization === 'manifest-verified' ? 'Manifest-listed' : model.quantization} · {model.context_length.toLocaleString()} ctx
                  {' · '}{model.artifact_role === 'projector' ? 'Vision projector artifact' : model.artifact_role === 'embedding_or_ranking' ? 'Embedding/ranking artifact' : model.artifact_role === 'chat_candidate' ? 'Chat template detected' : 'Role unverified'}
                  {model.context_verified ? '' : ' (unverified)'} · {model.file_size_gb.toFixed(1)} GB
                  {model.mmproj_path && (model.user_provided ? ' · Projector candidate; compatibility unverified' : ' · Projector configured')}
                  {!model.available && ' · Not found on disk'}
                </div>
                <div className="recording-item-usage" style={{ fontSize: 12, color: 'var(--text-muted)', marginTop: 2 }}>
                  {modelUsageLine(model)}
                </div>
              </div>
              {/* Discovery reports presence, not a digest verification. */}
              <span className={`hw-badge ${model.available ? 'available' : 'unavailable'}`}>
                {model.available ? 'Present' : 'Missing'}
              </span>
              {/* Which model is loaded and serving right now: the running
                  server's model_path matches this card's path, or the card's
                  digest-verified host-cache alias path. Honest and cheap
                  (manifest + stat only). */}
              {runningPath &&
                [model.path, cardCache[model.path]?.staged ? cardCache[model.path]?.cached_path : null]
                  .some(candidate => typeof candidate === 'string' && sameModelPath(candidate, runningPath)) && (
                <span className="hw-badge available" style={{ marginLeft: 8, background: 'var(--success-bg)' }} data-running-badge>
                  {modelStatus === 'LOADING' && !sameModelPath(selectedModelPath, model.path) ? 'Still serving' : modelStatus === 'LOADING' ? 'Starting' : 'Running now'}
                </span>
              )}
              {modelLoadInProgress && loadingTargetModel && sameModelPath(loadingTargetModel.path, model.path) &&
                (!runningPath || !sameModelPath(runningPath, model.path)) && (
                  <span className="hw-badge unavailable" style={{ marginLeft: 8 }} data-loading-target-badge>
                    Starting target
                  </span>
                )}
              {localInstall && (() => {
                const report = localReports.find(r => r.path === model.path);
                // Owner directive: the model cards must not show an "Unknown"
                // chip. That state means only "no evidence yet" and is
                // distorted while any model holds the runtime (the loaded
                // model's own memory counts against the pre-load estimate).
                // The full three-state legend and the per-file reasons stay
                // on the setup details lane, exactly as before.
                return report && report.state !== 'UNKNOWN' ? <span title={`${report.label} — ${report.reasons.join('; ')}`} style={{ marginLeft: 8 }}><LocalStateBadge state={report.state} /></span> : null;
              })()}
            </button>
          ))}
          {models.length === 0 && config && (
            <div className="empty-state">
              <h3>No models found</h3>
              <p>{localInstall ? 'Choose a Gemma model above, or add your own GGUF here. Your vault remains usable.' : 'This explicit legacy package view reports existing model files; it does not qualify them for the new local setup.'}</p>
            </div>
          )}
          </div>
          </div>
        </details>

        {selectedModel?.user_provided && (selectedModel.mmproj_candidates?.length ?? 0) > 0 && config &&
          sameModelPath(config.model_path, selectedModel.path) && (
          <div className="settings-row" data-testid="manual-projector-selection">
            <div>
              <div className="settings-row-label">Vision projector</div>
              <div className="settings-row-desc">
                Select a projector from this model folder, or use text-only. A candidate is not proof of compatibility; Power pins its digest for the load attempt and the runtime must accept the pair.
              </div>
            </div>
            <select
              aria-label="Vision projector"
              value={config.mmproj_path ?? ''}
              onChange={event => {
                const next: ModelConfig = { ...config, mmproj_path: event.target.value || undefined };
                setConfig(next);
                modelConfigProfiles.current[selectedModel.path] = { ...next };
              }}
            >
              <option value="">Text-only / no projector</option>
              {selectedModel.mmproj_candidates!.map(candidate => (
                <option key={candidate} value={candidate}>
                  {candidate.split(/[\\/]/).pop() ?? candidate}
                </option>
              ))}
            </select>
          </div>
        )}

        {/* Fast local cache — stream the model off the slow USB drive once,
            then launch from the host SSD/NVMe. The copy is digest-verified
            against the manifest in a single pass, so the cache never serves
            bytes the drive wouldn't vouch for. */}
        {selectedModelPath && cacheStatus !== null && (
          <div style={{
            marginBottom: '24px',
            padding: '12px 16px',
            background: cacheStatus.staged ? 'var(--success-bg)' : 'var(--bg-secondary)',
            border: `1px solid ${cacheStatus.staged ? 'var(--success-border, rgba(52,211,153,0.3))' : 'var(--border)'}`,
            borderRadius: 'var(--radius-md)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: '12px',
            flexWrap: 'wrap',
          }}>
            <div>
              <div style={{ fontSize: '13px', fontWeight: 600 }}>
                {cacheStatus.staged ? 'Staged host cache' : 'Host cache not staged'}
              </div>
              <div style={{ fontSize: '11px', color: 'var(--text-secondary)', marginTop: '2px' }}>
                {cacheStatus.staged
                  ? `Cached path: ${cacheStatus.cached_path} (${(cacheStatus.size_bytes ?? 0) / (1024 * 1024 * 1024)} GB). The cache marker is not a fresh digest check.`
                  : 'Optional: copy the existing model to the host disk. Staging verifies SHA-256 against the manifest; it does not download or load a model.'}
              </div>
            </div>
            {cacheStatus.staged ? (
              <button className="btn btn-secondary" disabled={stagingCache} onClick={stageToHostCache}>
                {stagingCache ? 'Staging…' : 'Re-stage'}
              </button>
            ) : (
              <button className="btn btn-primary" disabled={stagingCache} onClick={stageToHostCache}>
                {stagingCache ? 'Staging… (may copy multi-GB)' : 'Stage to host cache'}
              </button>
            )}
          </div>
        )}

        {/* Acceleration — one honest line. Per the owner's de-duplication
            directive the full device facts (GPU, RAM, VRAM, storage, backend
            health) live once, on the Hardware page; repeating them here is
            the clutter being removed. */}
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px', flexWrap: 'wrap', marginBottom: '24px' }}>
          <span className="hw-badge available" style={{ fontSize: '11px', fontWeight: 700 }}>
            Backend: {bestBackend?.toUpperCase() ?? 'Not reported'}
          </span>
          <span style={{ fontSize: '12px', color: 'var(--text-secondary)' }}>
            No speed rating. Full device facts are on the Hardware page.
          </span>
        </div>

        {(modelStatus === 'LOADED' || modelStatus === 'GENERATING') && (
          <details className="manager-report"><summary>Runtime details</summary>
          <div
            role="status"
            data-testid="model-active-runtime"
            style={{
              marginBottom: '20px',
              padding: '12px 16px',
              background: 'var(--bg-secondary)',
              border: '1px solid var(--border)',
              borderRadius: 'var(--radius-md)',
            }}
          >
            <div style={{ fontSize: '13px', fontWeight: 600, marginBottom: '4px' }}>
              Active runtime · launcher report
            </div>
            {activeRuntimeConfig ? (
              <div style={{ fontSize: '12px', color: 'var(--text-secondary)' }}>
                {activeRuntimeConfig.context_size.toLocaleString()} context · K cache {activeRuntimeConfig.cache_type_k ?? 'server default'} · V cache {activeRuntimeConfig.cache_type_v ?? 'server default'} · GPU layers {activeRuntimeConfig.gpu_layers === -1 ? 'all' : activeRuntimeConfig.gpu_layers}
                <div style={{ marginTop: '3px', color: 'var(--text-muted)' }}>
                  Launcher-reported settings; this is not a per-process VRAM measurement.
                </div>
                {activeStartReport && (
                  <div
                    data-testid="model-admission-receipt"
                    style={{ marginTop: '8px', paddingTop: '8px', borderTop: '1px solid var(--border)' }}
                  >
                    <div>
                      Last load request · {activeStartReport.requested_context.toLocaleString()} context · K {activeStartReport.requested_cache_type_k ?? 'server default'} · V {activeStartReport.requested_cache_type_v ?? 'server default'}
                    </div>
                    <div>
                      Active launch · {activeStartReport.started_context.toLocaleString()} context · K {activeStartReport.started_config.cache_type_k ?? 'server default'} · V {activeStartReport.started_config.cache_type_v ?? 'server default'}
                    </div>
                    {activeStartReport.note && (
                      <div style={{ marginTop: '4px', color: 'var(--text-muted)' }}>{activeStartReport.note}</div>
                    )}
                    {!activeStartReport.note && (
                      <div style={{ marginTop: '4px', color: 'var(--text-muted)' }}>
                        {activeStartReport.requested_context !== activeStartReport.started_context ||
                          activeStartReport.requested_cache_type_k !== activeStartReport.started_config.cache_type_k ||
                          activeStartReport.requested_cache_type_v !== activeStartReport.started_config.cache_type_v
                          ? 'SmartDeploy changed one or more requested settings. The active launch values above are authoritative.'
                          : 'The launcher admitted the requested context and K/V cache settings.'}
                      </div>
                    )}
                  </div>
                )}
              </div>
            ) : (
              <div style={{ fontSize: '12px', color: 'var(--text-secondary)' }}>
                The serving model is identified, but this launch path did not report its admitted context or KV cache settings. Per-process VRAM is not measured here.
              </div>
            )}
          </div>
          </details>
        )}

        {/* Model Configuration */}
        {config && (
          <details style={{ marginBottom: 18 }}>
            <summary style={{ cursor: 'pointer', fontWeight: 600, marginBottom: 12 }}>Advanced settings · context, cache, GPU and generation</summary>
            <h3 id="model-configuration" style={{ fontSize: '14px', fontWeight: 600, marginBottom: '12px', color: 'var(--text-secondary)' }}>
              Next load configuration
            </h3>
            <p className="ct-muted" style={{ fontSize: '12px', margin: '-6px 0 12px' }}>
              These are requested settings for the next load. SmartDeploy may reduce context or KV-cache precision to fit measured hardware; the active launcher-reported settings are shown above.
            </p>
            <div className="settings-section" style={{ marginBottom: '24px' }}>
              <div className="settings-section-body">
                <div className="settings-row">
                  <div>
                    <div className="settings-row-label">Context Size</div>
                    <div className="settings-row-desc">
                      Maximum context window for generation. 16K/32K need a quantized KV cache
                      (below) to fit small VRAM — pick q8_0 there.
                    </div>
                  </div>
                  <select
                    aria-label="Context Size" value={config.context_size}
                    onChange={e => {
                      const contextSize = Number(e.target.value);
                      // Host-adaptive default: large contexts switch the KV
                      // cache to q8_0 unless the user already chose something.
                      const nextConfig = { ...config, context_size: contextSize };
                      if (contextSize >= 16384 && !config.cache_type_v && !config.cache_type_k) {
                        nextConfig.cache_type_k = 'q8_0';
                        nextConfig.cache_type_v = 'q8_0';
                      }
                      setConfig(nextConfig);
                    }}
                  >
                    <option value={2048}>2048</option>
                    <option value={4096}>4096</option>
                    <option value={8192}>8192</option>
                    <option value={16384}>16384</option>
                    <option value={32768}>32768</option>
                    {/* The artifact's own trained context, offered whenever it
                        exceeds the fixed ladder — the model defines the
                        ceiling, not this list. */}
                    {!!contextBudget?.native_context && contextBudget.native_context > 32768 && (
                      <option value={contextBudget.native_context}>
                        {contextBudget.native_context} (model native)
                      </option>
                    )}
                  </select>
                </div>
                {contextBudget && (
                  <div
                    className="settings-row"
                    style={{
                      background: 'var(--bg-tertiary)',
                      borderRadius: 'var(--radius-sm)',
                      margin: '0 12px 12px',
                      padding: '10px 12px',
                    }}
                  >
                    <div>
                      <div className="settings-row-label" style={{ fontSize: '12px' }}>
                        Pre-load context estimate
                      </div>
                      <div className="settings-row-desc">
                        Candidate {contextBudget.granted_context.toLocaleString()} tokens · trained ceiling{' '}
                        {contextBudget.native_context
                          ? `${contextBudget.native_context.toLocaleString()} (read from the artifact)`
                          : 'unverified (artifact metadata unreadable)'}
                        {' '}· KV cache ≈{' '}
                        {contextBudget.kv_estimate_bytes
                          ? `${(contextBudget.kv_estimate_bytes / 2 ** 30).toFixed(1)} GiB`
                          : 'unverified'}
                        {' '}· estimated KV only. Final admission rechecks available RAM, measured VRAM, and commit headroom; it may choose a smaller context/cache. The active runtime above is the launcher-reported value.
                        {contextBudget.reasons.length > 0 &&
                          ` · ${contextBudget.reasons[contextBudget.reasons.length - 1]}`}
                      </div>
                    </div>
                  </div>
                )}
                <div className="settings-row">
                  <div>
                    <div className="settings-row-label">KV Cache (K)</div>
                    <div className="settings-row-desc">
                      Quantize the K cache to fit long contexts in small VRAM (q8_0 ≈ half of f16)
                    </div>
                  </div>
                  <select
                    aria-label="KV Cache (K)" value={config.cache_type_k ?? ''}
                    onChange={e => setConfig({ ...config, cache_type_k: e.target.value || undefined })}
                  >
                    <option value="">Server default (f16)</option>
                    <option value="q8_0">q8_0 (recommended ≥16K ctx)</option>
                    <option value="q4_0">q4_0 (smallest)</option>
                  </select>
                </div>
                <div className="settings-row">
                  <div>
                    <div className="settings-row-label">KV Cache (V)</div>
                    <div className="settings-row-desc">
                      Quantize the V cache — requires flash attention (auto by default)
                    </div>
                  </div>
                  <select
                    aria-label="KV Cache (V)" value={config.cache_type_v ?? ''}
                    onChange={e => {
                      const cacheTypeV = e.target.value || undefined;
                      const nextConfig = { ...config, cache_type_v: cacheTypeV };
                      // A quantized V cache needs flash attention — llama-server
                      // refuses the combination otherwise, so never let the UI
                      // build it. "Auto" stays untouched; an explicit "off"
                      // becomes "on" the moment a quantized V cache is picked.
                      if (cacheTypeV && config.flash_attention === false) {
                        nextConfig.flash_attention = true;
                      }
                      setConfig(nextConfig);
                    }}
                  >
                    <option value="">Server default (f16)</option>
                    <option value="q8_0">q8_0 (recommended ≥16K ctx)</option>
                    <option value="q4_0">q4_0 (smallest)</option>
                  </select>
                </div>
                <div className="settings-row">
                  <div>
                    <div className="settings-row-label">Flash Attention</div>
                    <div className="settings-row-desc">
                      {(config.cache_type_k || config.cache_type_v) && config.flash_attention === false
                        ? 'Required for quantized V cache; auto picks what the backend supports — the launcher still turns it ON for the quantized cache, so "Off" here does not describe the next launch'
                        : 'Required for quantized V cache; auto picks what the backend supports'}
                    </div>
                  </div>
                  <select
                    aria-label="Flash Attention" value={config.flash_attention === undefined ? '' : config.flash_attention ? 'on' : 'off'}
                    onChange={e =>
                      setConfig({
                        ...config,
                        flash_attention: e.target.value === '' ? undefined : e.target.value === 'on',
                      })
                    }
                  >
                    <option value="">Auto (server default)</option>
                    <option value="on">On</option>
                    <option value="off">Off</option>
                  </select>
                </div>
                <div className="settings-row">
                  <div>
                    <div className="settings-row-label">GPU Layers</div>
                    <div className="settings-row-desc">Number of layers to offload to GPU (-1 = all)</div>
                  </div>
                  <select aria-label="GPU Layers" value={config.gpu_layers} onChange={e => setConfig({ ...config, gpu_layers: Number(e.target.value) })}>
                    <option value={-1}>All (-1)</option>
                    <option value={0}>CPU Only (0)</option>
                    <option value={10}>10 layers</option>
                    <option value={20}>20 layers</option>
                    <option value={30}>30 layers</option>
                  </select>
                </div>
                <div className="settings-row">
                  <div>
                    <div className="settings-row-label">Temperature</div>
                    <div className="settings-row-desc">Controls randomness (0 = deterministic)</div>
                  </div>
                  <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                    <input
                      type="range" min="0" max="2" step="0.1" aria-label="Temperature" value={config.temperature}
                      onChange={e => setConfig({ ...config, temperature: Number(e.target.value) })}
                      style={{ width: '120px' }}
                    />
                    <span style={{ fontFamily: 'var(--font-mono)', fontSize: '13px' }}>{config.temperature.toFixed(1)}</span>
                  </div>
                </div>
                <div className="settings-row">
                  <div>
                    <div className="settings-row-label">Max Tokens</div>
                    <div className="settings-row-desc">Maximum tokens per response</div>
                  </div>
                  <select aria-label="Max Tokens" value={config.max_tokens} onChange={e => setConfig({ ...config, max_tokens: Number(e.target.value) })}>
                    <option value={1024}>1024</option>
                    <option value={2048}>2048</option>
                    <option value={4096}>4096</option>
                    <option value={8192}>8192</option>
                  </select>
                </div>
              </div>
            </div>
          </details>
        )}

        {/* Compact, like the classic Safety Pipeline box; the two long
            technical disclosures stay exported for readiness and sit one
            click away instead of two fixed paragraphs nobody reads. */}
        <div style={{ padding: '14px 16px', background: 'var(--bg-secondary)', border: '1px solid var(--border)', borderRadius: 'var(--radius-md)' }}>
          <h4 style={{ fontSize: '13px', fontWeight: 600, marginBottom: '6px' }}>🛡️ Safety pipeline</h4>
          <p style={{ fontSize: '12px', color: 'var(--text-secondary)', lineHeight: 1.6 }}>
            Model output never runs tools directly: <strong>Model → Parser → Tool action → Guardian → Execution</strong>. Security level: <strong>{securityLevel}</strong> (not a safety certification).
          </p>
          <details style={{ fontSize: '12px', color: 'var(--text-secondary)' }}>
            <summary style={{ cursor: 'pointer' }}>Technical boundary disclosures</summary>
            <p style={{ fontSize: '12px', color: 'var(--text-secondary)', lineHeight: 1.6 }}>{TRUSTED_HOST_DISCLOSURE}</p>
            <p style={{ fontSize: '12px', color: 'var(--text-secondary)', lineHeight: 1.6 }}>{CODING_ISOLATION_DISCLOSURE}</p>
          </details>
        </div>
        </>}
        </div>
      </div>
    </div>
  );
}
