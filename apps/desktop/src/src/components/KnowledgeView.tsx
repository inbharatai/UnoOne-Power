import { LocalReference } from './LocalReference';
import { ComputePreview } from './ComputePreview';
import { labControls, localTrainingUi } from '../lib/experimental';
import { useCallback, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { SkillExport, SkillImport } from './SkillExchange';
import type { ProcedureText } from '../lib/skillExchange';
import { ConnectFolderDrop } from './ConnectFolderDrop';
import { LearnCenter } from './LearnCenter';
import { TrainingRunCard, type RunEvent } from './TrainingRunCard';
import { listen } from '@tauri-apps/api/event';
import { tauriApi } from '../lib/tauri';
import { formatTime, type ChipTone } from '../lib/codingTask';
import {
  DEFAULT_BUDGET,
  DISTILL_LIMITS,
  EDGE_LABEL,
  EVIDENCE_KIND_LABEL,
  INDEX_LABEL,
  KIND_FILTERS,
  KNOWLEDGE_UPDATED_EVENT,
  TRAINING_EXPORT_DISABLED,
  checkExitLabel,
  completeTrustedSource,
  defaultPlatform,
  distillRequestProblems,
  exclusionLabel,
  isExportableKind,
  kindLabel,
  knowledgeApi,
  newUiEventId,
  parseTopics,
  refKey,
  refLabel,
  scalarLength,
  shortDigest,
  type DistillReport,
  type DistillRequest,
  type DistillRunSummary,
  type DistillSource,
  type ExportBundle,
  type ExportPreview,
  type ExportRequest,
  type KnowledgeDetailView,
  type KnowledgeHitView,
  type KnowledgeKind,
  type KnowledgeListFilter,
  type KnowledgeListView,
  type KnowledgeQuery,
  type KnowledgeSearchView,
  type KnowledgeStatus,
  type KnowledgeUpdatedPayload,
  type ListState,
  type RecallMode,
  type RecordRef,
  type SourceBadge,
  type TrustedSource,
} from '../lib/knowledge';
import {
  WORKSPACE_OPTIONS,
  JOB_STATUS_COMPLETED,
  JOB_STATUS_EVAL_REJECTED,
  CORRECTION_TYPES,
  CORRECTION_STATUS_APPROVED,
  CORRECTION_TYPE_WORKFLOW,
  PREFERENCE_SOURCE_CORRECTION,
  SKILL_STATUS_PROPOSED,
  SKILL_STATUS_VERIFIED,
  TRAINING_WORKLOAD_CONSENT_SENTENCE,
  learningApi,
  sourceInputProblems,
  stageInboxProblems,
  correctionProblems,
  preferenceProblems,
  skillProblems,
  inboxPreview,
  type LearningSource,
  type LearningInboxItem,
  type LearningCorrection,
  type PreferenceView,
  type LearningSkill,
  type ImportedSkill,
  type LearningBaseFacts,
  type LearningAdapterEntry,
  type LearningDatasetManifest,
  type LearningProgressSummary,
  type WorkspaceScope,
  type CorrectionType,
  type TrainingStatusReply,
  type TrainingProgressEvent,
  usableLossPoints,
} from '../lib/learning';
import { LearningChart } from './LearningChart';

// Stage 6 "Knowledge" view (design §3.2). A REVIEW surface over the one
// canonical encrypted vault:
// - on mount it reads only knowledge_status (and knowledge_list when the
//   store is initialized); every state-changing command needs a click and
//   reject / revoke / distill / export need a second confirming click that
//   sends the refs and hashes on screen;
// - the actions offered on a record are exactly the server's
//   `allowed_actions`;
// - every title, snippet, statement, excerpt and content string comes from a
//   source document and is shown as untrusted text only;
// - the deterministic method, the "heuristic" contradiction rule and the
//   historical (audit-only) recall mode are always labelled.

type Tab = 'learn' | 'explorer' | 'detail' | 'distiller' | 'sources' | 'training' | 'export';

type CoreSkillsInstallFeedback =
  | { kind: 'working' }
  | { kind: 'success'; enabled: number; alreadyEnabled: number; added: number; total: number }
  | { kind: 'error'; message: string };
const TABS: { id: Tab; label: string }[] = [
  { id: 'learn', label: 'Learn' },
  { id: 'explorer', label: 'Explorer' },
  { id: 'detail', label: 'Detail' },
  { id: 'distiller', label: 'Distiller' },
  { id: 'sources', label: 'Sources' },
  { id: 'training', label: 'Training' },
  { id: 'export', label: 'Export' },
];
const LIST_LIMIT = 50;
const SEARCH_LIMIT = 16;
const EXPORT_LIST_LIMIT = 100;
const MAX_QUERY_SCALARS = 256;
const MAX_REASON_SCALARS = 1024;
const MAX_EXPORT_REFS = 64;
const EMPTY_SOURCE: TrustedSource = { source_id: '', source_version: '', source_commit: '', file_digest: '' };
const LIST_STATES: { id: ListState; label: string }[] = [
  { id: 'all', label: 'All states' },
  { id: 'active', label: 'Active only' },
  { id: 'invalidated', label: 'Invalidated only' },
  { id: 'contradictory', label: 'Contradictory only' },
];

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

function matchesLibrarySearch(query: string, ...values: Array<string | number | null | undefined>): boolean {
  const needle = query.trim().toLocaleLowerCase();
  return !needle || values.some(value => String(value ?? '').toLocaleLowerCase().includes(needle));
}

type Results =
  | { type: 'list'; view: KnowledgeListView; filter: KnowledgeListFilter }
  | { type: 'search'; view: KnowledgeSearchView; query: KnowledgeQuery };

interface ExportChoice { reference: RecordRef; title: string; hit: KnowledgeHitView | null }

/** Listed exportable records first, then refs added from Detail; deduplicated by exact reference. */
function mergeExportChoices(listed: readonly KnowledgeHitView[], extra: readonly RecordRef[]): ExportChoice[] {
  const seen = new Set<string>();
  const out: ExportChoice[] = [];
  for (const hit of listed) {
    if (seen.has(refKey(hit.reference))) continue;
    seen.add(refKey(hit.reference));
    out.push({ reference: hit.reference, title: hit.title, hit });
  }
  for (const ref of extra) {
    if (seen.has(refKey(ref))) continue;
    seen.add(refKey(ref));
    out.push({ reference: ref, title: refLabel(ref), hit: null });
  }
  return out;
}

function Chip({ tone, children, kn }: { tone: ChipTone; children: ReactNode; kn?: string }) {
  return (
    <span className={`ct-chip ct-tone-${tone}`} data-kn={kn}>
      {children}
    </span>
  );
}

function SourceBadges({ source }: { source: SourceBadge }) {
  return (
    <span className="kn-badges" data-kn="source-badges">
      <Chip tone="neutral" kn="badge-source">source {source.source_id}</Chip>
      <Chip tone="neutral" kn="badge-version">version {shortDigest(source.source_version)}</Chip>
      <Chip tone="neutral" kn="badge-licence">licence {source.license}</Chip>
      <Chip tone="neutral" kn="badge-privacy">privacy {source.privacy}</Chip>
      <Chip tone="neutral" kn="badge-platform">platform {source.platforms.length ? source.platforms.join(', ') : 'none'}</Chip>
    </span>
  );
}

function StateBadges({ active, contradictory, invalidated }: { active: boolean; contradictory: boolean; invalidated: boolean }) {
  return (
    <>
      {invalidated && <Chip tone="bad" kn="badge-invalidated">Invalidated</Chip>}
      {contradictory && <Chip tone="warn" kn="badge-contradictory">Contradictory</Chip>}
      {!active && !invalidated && <Chip tone="neutral" kn="badge-inactive">Not active</Chip>}
    </>
  );
}

function RefButton({ reference, onOpen, disabled }: { reference: RecordRef; onOpen: (r: RecordRef) => void; disabled: boolean }) {
  return (
    <button
      className="btn btn-ghost btn-sm kn-ref"
      onClick={() => onOpen(reference)}
      disabled={disabled}
      aria-label={`Open ${refLabel(reference)}`}
      title={`digest ${reference.content_digest}`}
    >
      <code>{refLabel(reference)}</code>
    </button>
  );
}

function HitCard({ hit, onOpen, disabled }: { hit: KnowledgeHitView; onOpen: (r: RecordRef) => void; disabled: boolean }) {
  return (
    <li className="kn-hit" data-kn="hit" data-kind={hit.kind} data-id={hit.reference.logical_id}>
      <div className="ct-row">
        <Chip tone={hit.kind === 'approved_procedure' || hit.kind === 'verified_pattern' ? 'ok' : 'neutral'} kn="hit-kind">
          {kindLabel(hit.kind)}
        </Chip>
        <strong className="kn-title" data-kn="hit-title">{hit.title}</strong>
        <StateBadges active={hit.active} contradictory={hit.contradictory} invalidated={hit.invalidated} />
        <Chip tone={hit.mode === 'historical' ? 'warn' : 'neutral'} kn="hit-mode">
          {hit.mode === 'historical' ? 'Historical — audit only' : 'Current — exact file identity'}
        </Chip>
      </div>
      <SourceBadges source={hit.source} />
      {hit.snippet && (
        <p className="kn-snippet" data-kn="hit-snippet">
          <span className="ct-muted">From the source (untrusted text): </span>
          {hit.snippet}
        </p>
      )}
      <p className="ct-muted" data-kn="hit-why">Why recalled: {hit.why_recalled}</p>
      <div className="ct-row">
        <button
          className="btn btn-secondary btn-sm"
          onClick={() => onOpen(hit.reference)}
          disabled={disabled}
          aria-label={`Open detail of ${refLabel(hit.reference)}`}
        >
          Open detail
        </button>
        <span className="ct-muted">r{hit.reference.revision} · digest {shortDigest(hit.reference.content_digest)}</span>
      </div>
    </li>
  );
}

export function KnowledgeView({ initialTab }: { initialTab?: Tab }) {
  const [status, setStatus] = useState<KnowledgeStatus | null>(null);
  const [statusError, setStatusError] = useState('');
  const [tab, setTab] = useState<Tab>(initialTab ?? 'learn'); // prod opens on Learn; tests pick
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState('');
  const [notice, setNotice] = useState('');
  const [coreSkillsInstallFeedback, setCoreSkillsInstallFeedback] = useState<CoreSkillsInstallFeedback | null>(null);
  const [libraryQuery, setLibraryQuery] = useState('');
  const advancedToolsRef = useRef<HTMLDetailsElement>(null);
  const skillsAccordionRef = useRef<HTMLDetailsElement>(null);
  const skillEditorRef = useRef<HTMLDivElement>(null);
  const focusSkillsAfterNavigation = useRef(false);

  // Explorer
  const [text, setText] = useState('');
  const [mode, setMode] = useState<RecallMode>('historical');
  const [platform, setPlatform] = useState(defaultPlatform);
  const [sourceDraft, setSourceDraft] = useState<TrustedSource>(EMPTY_SOURCE);
  const [kinds, setKinds] = useState<KnowledgeKind[]>([]);
  const [listState, setListState] = useState<ListState>('all');
  const [results, setResults] = useState<Results | null>(null);

  // Detail
  const [detail, setDetail] = useState<KnowledgeDetailView | null>(null);
  const [rejectDialog, setRejectDialog] = useState<{ target: RecordRef; reason: string; boundTo: string } | null>(null);
  const [revokeDialog, setRevokeDialog] = useState<{ approved: RecordRef; boundTo: string } | null>(null);

  // Distiller
  const [sources, setSources] = useState<DistillSource[]>([]);
  const [pasteLabel, setPasteLabel] = useState('');
  const [pasteText, setPasteText] = useState('');
  const [grantedRoots, setGrantedRoots] = useState<string[] | null>(null);
  const [grantError, setGrantError] = useState('');
  const [fileRoot, setFileRoot] = useState('');
  const [filePath, setFilePath] = useState('');
  const [budget, setBudget] = useState({
    max_total_bytes: String(DEFAULT_BUDGET.max_total_bytes),
    max_candidates: String(DEFAULT_BUDGET.max_candidates),
    deadline_ms: String(DEFAULT_BUDGET.deadline_ms),
  });
  const [license, setLicense] = useState('unknown');
  const [topicsText, setTopicsText] = useState('');
  const [distillPreview, setDistillPreview] = useState<{ json: string; request: DistillRequest; hash: string } | null>(null);
  const [distillConfirm, setDistillConfirm] = useState(false);
  const [report, setReport] = useState<DistillReport | null>(null);
  const [runs, setRuns] = useState<DistillRunSummary[] | null>(null);
  const [runsError, setRunsError] = useState('');

  // Export
  const [exportOptions, setExportOptions] = useState<KnowledgeHitView[] | null>(null);
  const [extraExport, setExtraExport] = useState<RecordRef[]>([]);
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [includeEvidence, setIncludeEvidence] = useState(false);
  const [exportPreview, setExportPreview] = useState<{ json: string; request: ExportRequest; preview: ExportPreview } | null>(null);
  const [ackPrivate, setAckPrivate] = useState(false);
  const [exportConfirm, setExportConfirm] = useState(false);
  const [bundle, setBundle] = useState<ExportBundle | null>(null);

  // Sources (Private Learning Engine Phase 1, N1)
  const [learnSources, setLearnSources] = useState<LearningSource[] | null>(null);
  const [learnSourcesError, setLearnSourcesError] = useState('');
  const [sourceDraftId, setSourceDraftId] = useState('');
  const [sourceDraftLabel, setSourceDraftLabel] = useState('');
  const [sourceDraftRoot, setSourceDraftRoot] = useState('');
  const [sourceDraftWorkspace, setSourceDraftWorkspace] = useState<WorkspaceScope | string>('personal');
  const [sourceRemoveConfirm, setSourceRemoveConfirm] = useState<string | null>(null);

  // Inbox (Private Learning Engine Phase 1, N2) — staged intake, never
  // auto-promoted; promotion belongs to Phase 2.
  const [inboxItems, setInboxItems] = useState<LearningInboxItem[] | null>(null);
  const [inboxDraftSource, setInboxDraftSource] = useState('');
  const [inboxDraftLabel, setInboxDraftLabel] = useState('');
  const [inboxDraftText, setInboxDraftText] = useState('');
  const [inboxRemoveConfirm, setInboxRemoveConfirm] = useState<string | null>(null);
  const [corrections, setCorrections] = useState<LearningCorrection[] | null>(null);
  const [corrDraftOriginal, setCorrDraftOriginal] = useState('');
  const [corrDraftCorrected, setCorrDraftCorrected] = useState('');
  const [corrDraftType, setCorrDraftType] = useState<CorrectionType>('factual');
  const [corrRemoveConfirm, setCorrRemoveConfirm] = useState<string | null>(null);

  // Explicit preferences (Phase 2, N4) — the only surface that writes the
  // Preferences memory plane, always by an explicit user action.
  const [preferences, setPreferences] = useState<PreferenceView[] | null>(null);
  const [prefDraft, setPrefDraft] = useState('');
  const [replyScope, setReplyScope] = useState('');
  const [replyReview, setReplyReview] = useState<{
    key: string; content: string; previous: PreferenceView | undefined; scope: string;
  } | null>(null);
  const [prefRemoveConfirm, setPrefRemoveConfirm] = useState<string | null>(null);

  // Chat-lane skill ladder (Phase 2, N6) — proposed → verified → revoked;
  // verification is the user's explicit attestation, never the model's.
  const [skills, setSkills] = useState<LearningSkill[] | null>(null);
  const [skillDraftTitle, setSkillDraftTitle] = useState('');
  const [skillDraftSteps, setSkillDraftSteps] = useState('');
  const [skillVerifyConfirm, setSkillVerifyConfirm] = useState<LearningSkill | null>(null);
  const [skillRemoveConfirm, setSkillRemoveConfirm] = useState<LearningSkill | null>(null);
  const [importedSkills, setImportedSkills] = useState<ImportedSkill[] | null>(null);
  const [catalogRemoveConfirm, setCatalogRemoveConfirm] = useState<ImportedSkill | null>(null);
  const [catalogApproval, setCatalogApproval] = useState<ImportedSkill | null>(null);
  const [editingSource, setEditingSource] = useState<LearningSkill | null>(null);
  const skillEditingId = editingSource?.skill_id ?? null;
  const [procedureFailure, setProcedureFailure] = useState('');
  const [catalogFailure, setCatalogFailure] = useState('');
  const [reviewOnly, setReviewOnly] = useState(false);
  const procedureRead = useRef(0);
  const catalogRead = useRef(0);
  const [autoSkillConsent, setAutoSkillConsent] = useState(false);

  // Model-training compatibility (Phase 3, N7): facts are read LIVE from a
  // user-named artifact and the registry verdict is digest-only. Reading
  // trains nothing — this card only reports what the artifact and the
  // registry say, with every undeclared field shown as NOT DECLARED.
  const [modelFactsPath, setModelFactsPath] = useState('');
  const [modelFacts, setModelFacts] = useState<LearningBaseFacts | null>(null);
  const [modelFactsError, setModelFactsError] = useState('');
  const [adapters, setAdapters] = useState<LearningAdapterEntry[] | null>(null);
  const [adapterVerdicts, setAdapterVerdicts] = useState<Record<string, { compatible: boolean; reason?: string }>>({});

  // Dataset builds (Phase 3, N8): a manifest hashed against a real base
  // artifact, filtered over the approved-pool + verified-procedure rows.
  // A build is training PREP only — it never approves weight training, and
  // it records its honesty in the manifest itself (tokenization string,
  // quarantine list, dupe scan note).
  const [datasets, setDatasets] = useState<LearningDatasetManifest[] | null>(null);
  const [datasetNotice, setDatasetNotice] = useState('');
  const [datasetRemoveConfirm, setDatasetRemoveConfirm] = useState<string | null>(null);

  const mounted = useRef(false);
  const busyRef = useRef<string | null>(null);
  const grantsLoaded = useRef(false);
  const runsLoaded = useRef(false);
  const exportLoaded = useRef(false);

  const loadStatus = useCallback(async (): Promise<KnowledgeStatus | null> => {
    try {
      const next = await knowledgeApi.status();
      if (mounted.current) {
        setStatus(next);
        setStatusError('');
      }
      return next;
    } catch (e) {
      if (mounted.current) setStatusError(`Could not read the knowledge status: ${errorText(e)}`);
      return null;
    }
  }, []);

  // Mount: status, then the first page of records when initialized. Nothing else.
  useEffect(() => {
    let active = true;
    mounted.current = true;
    void (async () => {
      const first = await loadStatus();
      if (!active || !first?.initialized) return;
      const filter: KnowledgeListFilter = { kinds: [], state: 'all', offset: 0, limit: LIST_LIMIT };
      try {
        const view = await knowledgeApi.list(filter);
        if (active) setResults({ type: 'list', view, filter });
      } catch (e) {
        if (active) setError(`Could not list knowledge records: ${errorText(e)}`);
      }
    })();
    return () => { active = false; mounted.current = false; };
  }, [loadStatus]);

  // The content-free update event refreshes the status only (no content polling).
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    void listen<KnowledgeUpdatedPayload>(KNOWLEDGE_UPDATED_EVENT, () => {
      if (disposed || !mounted.current) return;
      void loadStatus();
    }).then(fn => { if (disposed) fn(); else unlisten = fn; }).catch(() => undefined);
    return () => { disposed = true; unlisten?.(); };
  }, [loadStatus]);

  const run = useCallback(async <T,>(label: string, fn: () => Promise<T>): Promise<T | undefined> => {
    if (busyRef.current) return undefined;
    busyRef.current = label;
    setBusy(label);
    setError('');
    setNotice('');
    try {
      return await fn();
    } catch (e) {
      if (mounted.current) setError(`${label} failed: ${errorText(e)}`);
      return undefined;
    } finally {
      busyRef.current = null;
      if (mounted.current) setBusy(null);
    }
  }, []);

  const loadRuns = useCallback(async () => {
    try {
      const list = await knowledgeApi.distillRuns();
      if (mounted.current) { setRuns(list); setRunsError(''); }
    } catch (e) {
      if (mounted.current) setRunsError(`Could not read past distillation runs: ${errorText(e)}`);
    }
  }, []);

  const loadGrantedRoots = useCallback(async () => {
    try {
      const info = await tauriApi.getAgentWorkspaceInfo();
      const roots = [info.effective_root, ...info.folders.filter(f => f.exists).map(f => f.root)]
        .map(r => r.trim())
        .filter(Boolean);
      const unique = [...new Set(roots)];
      if (!mounted.current) return;
      setGrantedRoots(unique);
      setGrantError('');
      setFileRoot(current => (current && unique.includes(current) ? current : unique[0] ?? ''));
    } catch (e) {
      if (mounted.current) { setGrantedRoots([]); setGrantError(`Could not read your granted folders: ${errorText(e)}`); }
    }
  }, []);

  const loadExportOptions = useCallback(async () => {
    try {
      const view = await knowledgeApi.list({ kinds: ['verified_pattern', 'approved_procedure'], state: 'active', offset: 0, limit: EXPORT_LIST_LIMIT });
      if (mounted.current) setExportOptions(view.items.filter(item => isExportableKind(item.kind)));
    } catch (e) {
      if (mounted.current) { setExportOptions([]); setError(`Could not list exportable records: ${errorText(e)}`); }
    }
  }, []);

  // Read-only loads happen when their tab is opened (a click), once per mount.
  useEffect(() => {
    if (tab === 'distiller') {
      if (!grantsLoaded.current) {
        grantsLoaded.current = true;
        void loadGrantedRoots();
      }
      if (!runsLoaded.current && status?.initialized) {
        runsLoaded.current = true;
        void loadRuns();
      }
    }
    if (tab === 'export' && !exportLoaded.current && status?.initialized) {
      exportLoaded.current = true;
      void loadExportOptions();
    }
  }, [tab, status, loadGrantedRoots, loadRuns, loadExportOptions]);

  // ------------------------------------------------------------ source registry
  const loadLearnSources = useCallback(async () => {
    try {
      const view = await learningApi.list();
      if (mounted.current) {
        setLearnSources(view.sources);
        setLearnSourcesError('');
      }
    } catch (e) {
      if (mounted.current) {
        setLearnSources([]);
        setLearnSourcesError(`Could not read your learning sources: ${errorText(e)}`);
      }
    }
  }, []);

  const loadInboxItems = useCallback(async () => {
    try {
      const view = await learningApi.inboxList();
      if (mounted.current) setInboxItems(view.items);
    } catch (e) {
      if (mounted.current) {
        setInboxItems([]);
        setError(`Could not load staged items: ${errorText(e)}`);
      }
    }
  }, []);

  const loadCorrections = useCallback(async () => {
    try {
      const view = await learningApi.correctionList();
      if (mounted.current) setCorrections(view.corrections);
    } catch (e) {
      if (mounted.current) {
        setCorrections([]);
        setError(`Could not load corrections: ${errorText(e)}`);
      }
    }
  }, []);

  const loadPreferences = useCallback(async () => {
    try {
      const view = await learningApi.preferenceList();
      if (mounted.current) {
        setPreferences(view.preferences);
        setReplyScope('review_scope' in view && typeof view.review_scope === 'string' ? view.review_scope : '');
        setReplyReview(null);
        setPrefRemoveConfirm(null);
      }
    } catch (e) {
      if (mounted.current) {
        setPreferences([]);
        setReplyScope('');
        setReplyReview(null);
        setPrefRemoveConfirm(null);
        setError(`Could not load preferences: ${errorText(e)}`);
      }
    }
  }, []);

  const loadSkills = useCallback(async () => {
    const request = ++procedureRead.current;
    setProcedureFailure('');
    setSkills(null);
    setSkillVerifyConfirm(null);
    setSkillRemoveConfirm(null);
    try {
      const view = await learningApi.skillList();
      if (mounted.current && request === procedureRead.current) setSkills(view.skills);
    } catch (e) {
      if (mounted.current && request === procedureRead.current) {
        setProcedureFailure(`Could not load procedures: ${errorText(e)}`);
      }
    }
  }, []);

  const loadImportedSkills = useCallback(async () => {
    const request = ++catalogRead.current;
    setCatalogFailure('');
    setImportedSkills(null);
    setCatalogApproval(null);
    setCatalogRemoveConfirm(null);
    try {
      const view = await learningApi.skillCatalogList();
      if (view.locked) throw new Error('Unlock your vault, then retry.');
      if (mounted.current && request === catalogRead.current) setImportedSkills(view.skills);
    } catch (e) {
      if (mounted.current && request === catalogRead.current) {
        setCatalogFailure(`Could not load skill guidance: ${errorText(e)}`);
      }
    }
  }, []);

  const loadAdapters = useCallback(async () => {
    try {
      const view = await learningApi.adapterList();
      if (mounted.current) setAdapters(view.adapters);
    } catch (e) {
      if (mounted.current) {
        setAdapters([]);
        setError(`Could not load trained adapters: ${errorText(e)}`);
      }
    }
  }, []);

  const loadDatasets = useCallback(async () => {
    try {
      const view = await learningApi.datasetList();
      if (mounted.current) setDatasets(view.datasets);
    } catch (e) {
      if (mounted.current) {
        setDatasets([]);
        setError(`Could not load training datasets: ${errorText(e)}`);
      }
    }
  }, []);

  // Training tab (Training-progress design 2026-11-08): one fresh read per
  // open, exactly like the other learning lists — what is on screen is the
  // live summary, never a cached one.
  const [progress, setProgress] = useState<LearningProgressSummary | null>(null);
  const [progressError, setProgressError] = useState('');
  const loadProgress = useCallback(async () => {
    try {
      const view = await learningApi.progressSummary();
      if (mounted.current) {
        setProgress(view);
        setProgressError('');
      }
    } catch (e) {
      if (mounted.current) {
        setProgress(null);
        setProgressError(`Could not read your teaching summary: ${errorText(e)}`);
      }
    }
  }, []);

  // Trainer lane (Phase 4): one status read on tab open, then a poll loop
  // ONLY while a live job runs — the read itself advances the detached
  // pipeline (the backend poll is a side effect of this read, by design).
  const [trainerLane, setTrainerLane] = useState<TrainingStatusReply | null>(null);
  const [trainerLaneError, setTrainerLaneError] = useState('');
  const loadTrainerLane = useCallback(async () => {
    try {
      const view = await learningApi.trainingStatus();
      if (mounted.current) {
        setTrainerLane(view);
        setTrainerLaneError('');
      }
      return view;
    } catch (e) {
      if (mounted.current) {
        setTrainerLane(null);
        setTrainerLaneError(`Could not read the trainer lane: ${errorText(e)}`);
      }
      return null;
    }
  }, []);

  // While a job runs on the lane the tab polls every 3 s so loss/stage notes
  // stream live (the read itself also advances the detached pipeline);
  // between runs one fresh read on tab open, no timer at all.
  const liveJobId = trainerLane?.live_job?.[0] ?? null;
  useEffect(() => {
    if (tab !== 'training') return;
    void loadTrainerLane();
    if (!liveJobId) return;
    const timer = window.setInterval(() => {
      if (mounted.current) void loadTrainerLane();
    }, 3000);
    return () => window.clearInterval(timer);
  }, [tab, liveJobId, loadTrainerLane]);

  // ------------------------------------------------------------ trainer lane
  const [trainerConsentConfirm, setTrainerConsentConfirm] = useState<'grant' | 'revoke' | null>(null);
  const [runDraft, setRunDraft] = useState<{ datasetId: string; artifactPath: string }>({ datasetId: '', artifactPath: '' });
  const [runDraftFacts, setRunDraftFacts] = useState<LearningBaseFacts | null>(null);
  const [runDraftFactsError, setRunDraftFactsError] = useState('');
  const [startConfirm, setStartConfirm] = useState(false);
  const [trainerCancelConfirm, setTrainerCancelConfirm] = useState(false);
  const [attachConfirm, setAttachConfirm] = useState<string | null>(null);

  const grantTrainingConsent = useCallback(async () => {
    if (!localTrainingUi) return;
    setBusy('Record training consent');
    try {
      await learningApi.trainingConsentGrant(TRAINING_WORKLOAD_CONSENT_SENTENCE);
      if (mounted.current) {
        setError('');
        setNotice('Training consent recorded — it covers this workload generally, never one dataset, and can be revoked at any time.');
        setTrainerConsentConfirm(null);
        await loadTrainerLane();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not record the training consent: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadTrainerLane]);

  const revokeTrainingConsent = useCallback(async () => {
    setBusy('Revoke training consent');
    try {
      await learningApi.trainingConsentRevoke();
      if (mounted.current) {
        setError('');
        setNotice('Training consent revoked. A running run is not cancelled by a revoke — cancellation stays explicit.');
        setTrainerConsentConfirm(null);
        await loadTrainerLane();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not revoke the training consent: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadTrainerLane]);

  /** Live digest check of the drafted artifact against the picked dataset's
   *  declared base (the same digest identity law the backend enforces). */
  const checkRunArtifact = useCallback(async () => {
    const artifact = runDraft.artifactPath.trim();
    if (!artifact) {
      setError('Type the model artifact (.gguf) path to check against the dataset base.');
      return;
    }
    setBusy('Check model artifact');
    try {
      const compatibility = await learningApi.trainingCompatibility(artifact);
      if (!compatibility.compatible) {
        if (mounted.current) {
          setRunDraftFacts(null);
          setRunDraftFactsError(compatibility.reason || 'The selected model does not match this machine’s pinned trainer base.');
        }
        return;
      }
      const view = await learningApi.modelFacts(artifact);
      if (mounted.current) {
        setRunDraftFacts(view.facts);
        setRunDraftFactsError('');
        setError('');
      }
    } catch (e) {
      if (mounted.current) {
        setRunDraftFacts(null);
        setRunDraftFactsError(errorText(e));
      }
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [runDraft.artifactPath]);

  const startTrainingRun = useCallback(async () => {
    if (!localTrainingUi) return;
    const datasetId = runDraft.datasetId.trim();
    const artifact = runDraft.artifactPath.trim();
    const dataset = (trainerLane?.datasets ?? []).find(d => d.dataset_id === datasetId);
    if (!dataset || dataset.status !== 'ready') {
      setError('Pick a built, ready dataset for this run.');
      return;
    }
    if (!artifact) {
      setError('Type the model artifact (.gguf) whose base this run trains.');
      return;
    }
    setBusy('Start training run');
    try {
      const view = await learningApi.trainingStart(datasetId, dataset.workspace, artifact);
      if (mounted.current) {
        setError('');
        setNotice(`Training run started: ${view.job.job_id} (${view.job.status}). It runs detached — progress streams here and survives closing this tab.`);
        setRunDraft({ datasetId: '', artifactPath: '' });
        setRunDraftFacts(null);
        setStartConfirm(false);
        await loadTrainerLane();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not start the run: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [runDraft, trainerLane, loadTrainerLane]);

  const cancelTrainingJob = useCallback(async () => {
    setBusy('Cancel training run');
    try {
      await learningApi.trainingCancel();
      if (mounted.current) {
        setError('');
        setNotice('Cancellation requested — the run stops at the next poll and the job record ends CANCELLED. Nothing registers from a cancelled run.');
        setTrainerCancelConfirm(false);
        await loadTrainerLane();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not cancel the run: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadTrainerLane]);

  const attachLearnedAdapter = useCallback(async (adapterPath: string, artifactPath: string) => {
    setBusy('Load learned adapter');
    try {
      const view = await learningApi.adapterAttach(adapterPath, artifactPath);
      const vaultInfo = await tauriApi.detectVault();
      const vaultRoot = vaultInfo.detected ? vaultInfo.vault_root : '';
      if (!vaultRoot) throw new Error('Unlock the local vault before loading a learned adapter.');
      // This is an explicit user-confirmed action. Send the exact verified
      // config through UNOONE's ordinary model-start lane, then verify the
      // served report retained the requested adapter identity.
      window.dispatchEvent(new Event('unoone:model-manual-control'));
      await tauriApi.startModelServer(view.config, vaultRoot);
      const [health, report] = await Promise.all([
        tauriApi.checkModelHealth(),
        tauriApi.getStartReport(),
      ]);
      if (!health.model_id) throw new Error('The model lane returned without a verified serving identity.');
      if (report?.started_config.lora_adapter_sha256 !== view.config.lora_adapter_sha256 ||
          report?.started_config.lora_base_sha256 !== view.config.lora_base_sha256) {
        throw new Error('The model lane did not confirm the requested adapter/base digest pair.');
      }
      if (mounted.current) {
        setError('');
        setNotice(`Learned adapter is loaded and verified against its registered base. Model: ${view.config.model_path}. ${view.note}`);
        setAttachConfirm(null);
      }
    } catch (e) {
      if (mounted.current) setError(`Could not load the learned adapter: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, []);

  // The registry is small; a FRESH list on every tab open (no once-ref):
  // what is on screen is always what is registered now.
  useEffect(() => {
    setAutoSkillConsent(false);
    if (tab === 'sources') {
      if (focusSkillsAfterNavigation.current) {
        focusSkillsAfterNavigation.current = false;
        if (skillsAccordionRef.current) skillsAccordionRef.current.open = true;
        requestAnimationFrame(() => skillEditorRef.current?.scrollIntoView?.({ behavior: 'smooth', block: 'start' }));
      }
      void loadLearnSources();
      void loadInboxItems();
      void loadCorrections();
      void loadPreferences();
      void loadSkills();
      void loadImportedSkills();
      void loadAdapters();
      void loadDatasets();
    }
    if (tab === 'training') {
      void loadProgress();
    }
  }, [tab, loadLearnSources, loadInboxItems, loadCorrections, loadPreferences, loadSkills, loadImportedSkills, loadAdapters, loadDatasets, loadProgress]);

  /** Retrieval-enabled registered sources are the only staging targets. */
  const stagingSources = (learnSources ?? []).filter(src => src.include_in_retrieval);

  const stageInboxItem = useCallback(async () => {
    const input = {
      source_id: inboxDraftSource.trim(),
      label: inboxDraftLabel.trim(),
      text: inboxDraftText.trim(),
    };
    setBusy('Stage into inbox');
    try {
      const view = await learningApi.inboxStage(input);
      if (mounted.current) {
        setNotice([
          `Staged into inbox "${view.item.label}" (revision ${view.item.revision} of source ${view.item.source_id}).`,
          view.item.near_duplicate_of
            ? `Flagged: cosinely near item ${view.item.near_duplicate_of.slice(0, 12)} (score ${view.item.near_duplicate_cosine?.toFixed(2)}). Kept — nothing was dropped.`
            : '',
          'Staged material is never used until a promotion step you approve (Phase 2).',
        ].filter(Boolean).join(' '));
        setInboxDraftSource('');
        setInboxDraftLabel('');
        setInboxDraftText('');
        setError('');
        await Promise.all([loadInboxItems(), loadLearnSources()]);
      }
    } catch (e) {
      if (mounted.current) setError(`Could not stage into the inbox: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [inboxDraftSource, inboxDraftLabel, inboxDraftText, loadInboxItems, loadLearnSources]);

  const removeInboxItem = useCallback(async (itemId: string) => {
    setBusy('Remove staged item');
    try {
      await learningApi.inboxRemove(itemId);
      if (mounted.current) {
        setError('');
        await loadInboxItems();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not remove the staged item: ${errorText(e)}`);
    } finally {
      if (mounted.current) {
        setInboxRemoveConfirm(null);
        setBusy(null);
      }
    }
  }, [loadInboxItems]);

  const captureCorrection = useCallback(async () => {
    const input = {
      original_text: corrDraftOriginal.trim(),
      corrected_text: corrDraftCorrected.trim(),
      declared_type: corrDraftType,
    };
    setBusy('Capture correction');
    try {
      const view = await learningApi.correctionCapture(input);
      if (mounted.current) {
        setNotice([
          `Captured "${input.original_text.slice(0, 40)}" → "${input.corrected_text.slice(0, 40)}" (${view.correction.declared_type}).`,
          view.correction.repeat_count > 1
            ? `Seen ${view.correction.repeat_count} times now — repeated corrections build confidence.`
            : '',
          'It only becomes a learning example when you approve it below; nothing is automatic.',
        ].filter(Boolean).join(' '));
        setCorrDraftOriginal('');
        setCorrDraftCorrected('');
        setError('');
        await loadCorrections();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not capture the correction: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [corrDraftOriginal, corrDraftCorrected, corrDraftType, loadCorrections]);

  const approveCorrection = useCallback(async (correctionId: string) => {
    setBusy('Approve correction');
    try {
      await learningApi.correctionApprove(correctionId);
      if (mounted.current) {
        setNotice(
          `Approved as a learning example. Only user-approved pairs ever enter the example pool.`,
        );
        await loadCorrections();
        setError('');
      }
    } catch (e) {
      if (mounted.current) setError(`Could not approve the correction: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadCorrections]);

  const removeCorrection = useCallback(async (correctionId: string) => {
    setBusy('Remove correction');
    try {
      await learningApi.correctionRemove(correctionId);
      if (mounted.current) {
        setError('');
        await loadCorrections();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not remove the correction: ${errorText(e)}`);
    } finally {
      if (mounted.current) {
        setCorrRemoveConfirm(null);
        setBusy(null);
      }
    }
  }, [loadCorrections]);

  const approveReplyDefault = async () => {
    if (!replyReview || !replyScope || replyReview.scope !== replyScope) return;
    const { previous, content } = replyReview;
    setBusy('Save preference');
    setNotice('');
    setError('');
    try {
      await learningApi.preferenceSave({
        text: `unoone:reviewed:v1:${replyReview.scope}|${previous?.pref_id ?? 'new'}|${content}`,
      });
      if (mounted.current) setNotice(`Reply default saved: ${content}.`);
    } catch (e) {
      if (mounted.current) setError(`Could not save the reply default: ${errorText(e)}`);
    } finally {
      if (mounted.current) {
        setReplyReview(null);
        await loadPreferences();
        if (mounted.current) setBusy(null);
      }
    }
  };

  /** Save one explicit preference from the draft (user-invoked only). */
  const savePreference = useCallback(async () => {
    if (prefDraft.trim().startsWith('unoone:reviewed:v1:')) return;
    setBusy('Save preference');
    try {
      await learningApi.preferenceSave({ text: prefDraft.trim() });
      if (mounted.current) {
        setNotice(
          'Note saved as reference data. Remove it here at any time.',
        );
        setPrefDraft('');
        await loadPreferences();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not save the preference: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [prefDraft, loadPreferences]);

  /** Promote ONE approved preference-type correction (N3 → N4, explicit).
   *  The pair's corrected text is passed in from the rendered row, so the
   *  memoized handler never reads a stale corrections list. */
  const promoteCorrectionToPreference = useCallback(async (correctionId: string, text: string) => {
    setBusy('Use as preference');
    try {
      await learningApi.preferenceSave({
        text,
        origin_correction_id: correctionId,
      });
      if (mounted.current) {
        setNotice('Preference saved from the approved correction; its provenance is kept.');
        await loadPreferences();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not save that preference: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadPreferences]);

  const removePreference = useCallback(async (prefId: string) => {
    setBusy('Remove preference');
    try {
      await learningApi.preferenceRemove(prefId.startsWith('owner-default-') ? `${prefId}|${replyScope}` : prefId);
      if (mounted.current) {
        setNotice('Preference removed — the next run reads a plane without it.');
        setPrefRemoveConfirm(null);
        await loadPreferences();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not remove the preference: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadPreferences,replyScope]);

  /** Save one procedure as a PROPOSAL (verification is a separate step). */
  const saveImportedDraft = async ({ title, steps }: ProcedureText) => {
    setBusy('Save pasted procedure');
    setNotice('');
    setError('');
    try {
      const { skill } = await learningApi.skillSave({ title, steps });
      if (!mounted.current) return false;
      setNotice(skill.status === SKILL_STATUS_PROPOSED
        ? 'Local proposal saved. Review it in Saved procedures before verifying.'
        : 'The vault returned an existing procedure. Check its status in Saved procedures.');
      await loadSkills();
      return true;
    } catch (e) {
      if (mounted.current) setError(`Could not import this procedure: ${errorText(e)} Check your vault and retry.`);
      return false;
    } finally {
      if (mounted.current) setBusy(null);
    }
  };

  const saveSkill = useCallback(async () => {
    setBusy('Save procedure');
    setNotice('');
    setError('');
    try {
      const result = editingSource
        ? await learningApi.skillRevise({
          skill_id: editingSource.skill_id,
          expected_revision: editingSource.updated_at,
          title: skillDraftTitle.trim(),
          steps: skillDraftSteps.trim(),
        })
        : await learningApi.skillSave({
          title: skillDraftTitle.trim(),
          steps: skillDraftSteps.trim(),
        });
      if (mounted.current) {
        setNotice(skillEditingId
          ? (result.skill.skill_id === skillEditingId
            ? 'No changes were made to this proposal.'
            : `Revised proposal saved. Record ${skillEditingId} was retired and replaced by ${result.skill.skill_id} at ${result.skill.updated_at}. Perform it and attest again before verification.`)
          : 'Procedure saved as a proposal. It becomes verified only after you attest below that you performed the steps and they worked as written.');
        setEditingSource(null);
        setSkillDraftTitle('');
        setSkillDraftSteps('');
        await loadSkills();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not save the procedure: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [skillDraftTitle, skillDraftSteps, skillEditingId, editingSource, loadSkills]);

  const beginSkillRevision = useCallback((item: LearningSkill) => {
    setSkillRemoveConfirm(null);
    setEditingSource(item);
    setSkillDraftTitle(item.title);
    setSkillDraftSteps(item.steps);
    setSkillVerifyConfirm(null);
    setError('');
    setNotice('');
    document.querySelector<HTMLInputElement>('[data-kn="skill-title"]')?.focus();
  }, []);

  const beginAutoSkillProcedureDraft = useCallback((item: ImportedSkill) => {
    const lines = item.content.split(/\r?\n/);
    const closingFrontmatter = lines[0]?.trim() === '---'
      ? lines.findIndex((line, index) => index > 0 && line.trim() === '---')
      : -1;
    const steps = (closingFrontmatter >= 0
      ? lines.slice(closingFrontmatter + 1).join('\n')
      : item.content).trim();
    setEditingSource(null);
    setSkillDraftTitle(`AutoSkill: ${item.name.replace(/-/g, ' ')}`);
    setSkillDraftSteps(steps);
    setSkillVerifyConfirm(null);
    setError('');
    setNotice('Copied this AutoSkill into a separate editable procedure draft. Review it before saving; you must perform and attest the steps before it can be verified. The AutoSkill record remains unchanged.');
    skillEditorRef.current?.scrollIntoView?.({ behavior: 'smooth', block: 'center' });
    document.querySelector<HTMLInputElement>('[data-kn="skill-title"]')?.focus();
  }, []);

  const cancelSkillRevision = useCallback(() => {
    setEditingSource(null);
    setSkillDraftTitle('');
    setSkillDraftSteps('');
  }, []);

  /** Promote ONE approved workflow-type correction (N3 → ladder, explicit).
   *  The pair's texts are passed in from the rendered row, so the memoized
   *  handler never reads a stale corrections list. */
  const promoteCorrectionToSkill = useCallback(async (correctionId: string, title: string, steps: string) => {
    setBusy('Turn into procedure');
    setError('');
    setNotice('');
    try {
      await learningApi.skillSave({
        title,
        steps,
        origin_correction_id: correctionId,
      });
      if (mounted.current) {
        setNotice('Procedure proposed from the approved correction; its provenance is kept. Open Skills and procedures to review it.');
        await loadSkills();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not save that procedure: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadSkills]);

  /** Attested verification: the on-screen confirm sentence IS the user's
   *  attestation; the backend binds it into the receipt. */
  const verifySkill = useCallback(async (item: LearningSkill) => {
    const skillId = item.skill_id;
    setNotice('');
    setError('');
    setBusy('Verify procedure');
    try {
      await learningApi.skillVerify(skillId, item.updated_at);
      if (mounted.current) {
        setError('');
        setNotice('Procedure verified: your attestation and the deterministic checks are recorded in its receipt.');
        if (skillEditingId === skillId) cancelSkillRevision();
        await loadSkills();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not verify the procedure: ${errorText(e)}`);
      if (mounted.current) await loadSkills();
    } finally {
      if (mounted.current) {
        setSkillVerifyConfirm(null);
        setBusy(null);
      }
    }
  }, [loadSkills, skillEditingId, cancelSkillRevision]);

  const removeSkill = useCallback(async (item: LearningSkill) => {
    const skillId = item.skill_id;
    setNotice('');
    setError('');
    setBusy('Remove procedure');
    try {
      const result = await learningApi.skillRemove(skillId, item.updated_at);
      if (!result.removed) throw new Error('This entry may already have been removed.');
      if (mounted.current) {
        setError('');
        setNotice('Procedure removed from the active list. The audit record remains in your vault.');
        if (skillEditingId === skillId) cancelSkillRevision();
        await loadSkills();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not remove the procedure: ${errorText(e)}`);
      if (mounted.current) await loadSkills();
    } finally {
      if (mounted.current) {
        setSkillRemoveConfirm(null);
        setBusy(null);
      }
    }
  }, [loadSkills, skillEditingId, cancelSkillRevision]);

  const installCoreSkills = useCallback(async () => {
    setBusy('Install or update UNOONE core skills');
    setError('');
    setNotice('');
    setCoreSkillsInstallFeedback({ kind: 'working' });
    try {
      const result = await learningApi.skillBuiltinInstall();
      if (mounted.current) {
        setError('');
        setCoreSkillsInstallFeedback({
          kind: 'success',
          enabled: result.enabled + result.already_enabled,
          alreadyEnabled: result.already_enabled,
          added: result.added,
          total: result.total,
        });
        setNotice(
          `UNOONE core skills: ${result.enabled + result.already_enabled} currently enabled, ${result.enabled} newly enabled, ${result.already_enabled} already current, ${result.added} added or updated (${result.total} total). Guidance only; tools and permissions are checked on every run.`,
        );
        await loadImportedSkills();
      }
    } catch (e) {
      if (mounted.current) {
        const message = `Could not install or update UNOONE core skills: ${errorText(e)}`;
        setError(message);
        setCoreSkillsInstallFeedback({ kind: 'error', message });
      }
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadImportedSkills]);

  const approveImportedSkill = useCallback(async (item: ImportedSkill) => {
    const skillKey = item.skill_key;
    setNotice('');
    setError('');
    setBusy('Enable skill guidance');
    try {
      await learningApi.skillCatalogApprove(skillKey, item.updated_at);
      if (mounted.current) {
        setError('');
        setNotice('Skill guidance enabled for matching requests. It cannot grant tools or permissions.');
        await loadImportedSkills();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not enable skill guidance: ${errorText(e)}`);
      if (mounted.current) await loadImportedSkills();
    } finally {
      if (mounted.current) { setCatalogApproval(null); setCatalogRemoveConfirm(null); setBusy(null); }
    }
  }, [loadImportedSkills]);

  const removeImportedSkill = useCallback(async (item: ImportedSkill) => {
    const skillKey = item.skill_key;
    setNotice('');
    setError('');
    setBusy('Remove imported skill');
    try {
      const result = await learningApi.skillCatalogRemove(skillKey, item.updated_at);
      if (!result.removed) throw new Error('This entry may already have been removed.');
      if (mounted.current) {
        setError('');
        setNotice('Imported skill removed from the active catalog.');
        setCatalogRemoveConfirm(null);
        await loadImportedSkills();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not remove imported skill: ${errorText(e)}`);
      if (mounted.current) await loadImportedSkills();
    } finally {
      if (mounted.current) { setCatalogApproval(null); setCatalogRemoveConfirm(null); setBusy(null); }
    }
  }, [loadImportedSkills]);

  const autoBuildSkills = useCallback(async () => {
    if (!autoSkillConsent) {
      setError('Allow this one-time AutoSkill history review before building drafts.');
      return;
    }
    setBusy('Build AutoSkill drafts');
    setError('');
    setNotice('');
    try {
      const result = await learningApi.skillAutoBuild(true);
      if (mounted.current) {
        setError('');
        if (result.created) {
          setReviewOnly(true);
          setLibraryQuery('');
          requestAnimationFrame(() => {
            if (skillsAccordionRef.current) skillsAccordionRef.current.open = true;
          });
        }
        setNotice(`AutoSkill scanned ${result.history_records_scanned} recent records and found ${result.suggestions} pattern${result.suggestions === 1 ? '' : 's'} with at least three distinct completed inputs; ${result.created} new unverified draft${result.created === 1 ? '' : 's'} saved for review.`);
        await loadImportedSkills();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not build AutoSkill drafts: ${errorText(e)}`);
    } finally {
      if (mounted.current) {
        // This checkbox is a one-shot consent for this specific scan. Clear
        // it after both success and failure so a retry always requires a
        // fresh, visible user action.
        setAutoSkillConsent(false);
        setBusy(null);
      }
    }
  }, [autoSkillConsent, loadImportedSkills]);

  // Read ONE artifact's living facts. The backend refuses folders, missing
  // files and non-GGUF files honestly; nothing is cached between clicks.
  const readModelFacts = useCallback(async () => {
    const path = modelFactsPath.trim();
    if (!path) {
      setModelFactsError('Name the model artifact to read.');
      return;
    }
    setBusy('Read model facts');
    try {
      const view = await learningApi.modelFacts(path);
      if (mounted.current) {
        setModelFacts(view.facts);
        setModelFactsError('');
        setNotice('Facts read live from the artifact — nothing here is cached or guessed.');
      }
    } catch (e) {
      if (mounted.current) {
        setModelFacts(null);
        setModelFactsError(errorText(e));
        setNotice('');
      }
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [modelFactsPath]);

  // The digest-only verdict: THIS recorded adapter binding against THIS
  // base digest. Never name-matched; a refused check shows the backend's
  // honest reason verbatim.
  const checkAdapterCompat = useCallback(async (adapterId: string, baseSha256: string) => {
    setBusy('Check compatibility');
    try {
      const view = await learningApi.adapterCompat(baseSha256, adapterId);
      if (mounted.current) {
        setAdapterVerdicts(prev => ({ ...prev, [adapterId]: view }));
      }
    } catch (e) {
      if (mounted.current) {
        setError(errorText(e));
      }
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, []);

  // Build a dataset manifest against the NAMED base artifact. The backend
  // hashes the artifact live, quarantines PII/secret rows, refuses exact
  // duplicates and splits BY SOURCE GROUP; the manifest is honest about
  // what it is (training PREP, not a training approval).
  const buildDataset = useCallback(async (artifactPath: string) => {
    const path = artifactPath.trim();
    if (!path) {
      setError('Name the base model artifact to hash for this build.');
      return;
    }
    setBusy('Build dataset');
    try {
      const view = await learningApi.datasetBuild(path);
      if (mounted.current) {
        setError('');
        setDatasetNotice(
          `Built ${view.dataset.dataset_id} over base ${view.dataset.base_sha256.slice(0, 12)}… — ` +
          `${view.dataset.row_count} rows, ${view.dataset.train_groups.length} training groups, ` +
          `${view.dataset.eval_groups.length} eval groups, ${view.dataset.quarantine.length} quarantined` +
          `${view.dataset.near_dup_excluded.length ? `, ${view.dataset.near_dup_excluded.length} near-duplicates excluded` : ''}. ` +
          'A build is prepared material, not a training approval.',
        );
        await loadDatasets();
      }
    } catch (e) {
      if (mounted.current) {
        setError(`Could not build the dataset: ${errorText(e)}`);
        setDatasetNotice('');
      }
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadDatasets]);

  const removeDataset = useCallback(async (datasetId: string) => {
    setBusy('Remove dataset');
    try {
      await learningApi.datasetRemove(datasetId);
      if (mounted.current) {
        setError('');
        setNotice('Dataset manifest removed — the pools keep their rows.');
        setDatasetNotice('');
        await loadDatasets();
      }
    } catch (e) {
      if (mounted.current) setError(`Could not remove the dataset: ${errorText(e)}`);
    } finally {
      if (mounted.current) {
        setDatasetRemoveConfirm(null);
        setBusy(null);
      }
    }
  }, [loadDatasets]);

  const saveLearnSource = useCallback(async () => {
    const input = {
      source_id: sourceDraftId.trim().toLowerCase(),
      label: sourceDraftLabel.trim(),
      root: sourceDraftRoot.trim(),
      workspace: sourceDraftWorkspace,
    };
    setBusy('Save source');
    try {
      await learningApi.upsert(input);
      if (mounted.current) {
        setSourceDraftId('');
        setSourceDraftLabel('');
        setSourceDraftWorkspace('personal');
        setNotice(`Saved learning source "${input.label}". The live grant gate still applies at every read.`);
        await loadLearnSources();
        setError('');
      }
    } catch (e) {
      if (mounted.current) setError(`Could not save the learning source: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [sourceDraftId, sourceDraftLabel, sourceDraftRoot, sourceDraftWorkspace, loadLearnSources]);

  const toggleLearnSource = useCallback(async (src: LearningSource) => {
    setBusy('Toggle source');
    try {
      // Re-upserting the same id preserves training eligibility on the
      // backend (Phase 1: training consent is a separate command).
      await learningApi.upsert({
        source_id: src.source_id,
        label: src.label,
        root: src.root,
        workspace: src.workspace,
        include_in_retrieval: !src.include_in_retrieval,
        created_at: src.created_at,
      });
      if (mounted.current) {
        await loadLearnSources();
        setError('');
      }
    } catch (e) {
      if (mounted.current) setError(`Could not update the learning source: ${errorText(e)}`);
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadLearnSources]);

  const removeLearnSource = useCallback(async (sourceId: string) => {
    setBusy('Remove source');
    try {
      const view = await learningApi.remove(sourceId);
      if (mounted.current) {
        setNotice(view.removed > 0
          ? `Removed learning source "${sourceId}" (${view.removed} record${view.removed === 1 ? '' : 's'} tombstoned).`
          : 'Nothing to remove — the source was already gone.');
        setSourceRemoveConfirm(null);
        await loadLearnSources();
        setError('');
      }
    } catch (e) {
      if (mounted.current) {
        setSourceRemoveConfirm(null);
        setError(`Could not remove the learning source: ${errorText(e)}`);
      }
    } finally {
      if (mounted.current) setBusy(null);
    }
  }, [loadLearnSources]);

  // A confirm dialog is bound to the record that was on screen when it opened.
  const detailKey = detail ? refKey(detail.reference) : null;
  useEffect(() => {
    setRejectDialog(d => (d && d.boundTo !== detailKey ? null : d));
    setRevokeDialog(d => (d && d.boundTo !== detailKey ? null : d));
  }, [detailKey]);

  // ------------------------------------------------------------- derived
  const isBusy = busy !== null;
  const installingCoreSkills = busy === 'Install or update UNOONE core skills';
  const initialized = status?.initialized === true;
  const trusted = completeTrustedSource(sourceDraft);
  const effectiveMode: RecallMode = mode === 'current' && trusted ? 'current' : 'historical';
  const orderedKinds = KIND_FILTERS.map(k => k.kind).filter(k => kinds.includes(k));

  const learnSourceInput = {
    source_id: sourceDraftId.trim().toLowerCase(),
    label: sourceDraftLabel.trim(),
    root: sourceDraftRoot.trim(),
    workspace: sourceDraftWorkspace,
  };
  const learnSourceProblems = sourceInputProblems(learnSourceInput);
  const inboxInput = {
    source_id: inboxDraftSource.trim(),
    label: inboxDraftLabel.trim(),
    text: inboxDraftText.trim(),
  };
  const inboxProblems = stageInboxProblems(inboxInput);
  const corrInput = {
    original_text: corrDraftOriginal.trim(),
    corrected_text: corrDraftCorrected.trim(),
    declared_type: corrDraftType,
  };
  const corrProblems = correctionProblems(corrInput);
  const prefProblems = prefDraft.trim().startsWith('unoone:reviewed:v1:')
    ? ['Use the reply default selectors to review this change.'] : preferenceProblems(prefDraft);
  const replyChoices = [
    { key: 'units', title: 'Measurement units', options: ['metric', 'imperial'] },
    { key: 'style', title: 'Answer style', options: ['concise', 'bullets', 'detailed'] },
    { key: 'language', title: 'Reply language', options: ['English', 'Hindi', 'Bengali', 'Tamil', 'Telugu', 'Kannada', 'Malayalam', 'Spanish', 'French', 'German'] },
  ];
  const editorOccupied = Boolean(skillDraftTitle || skillDraftSteps || skillEditingId);
  const staleRevision = editingSource && !skills?.some(item => item.skill_id === editingSource.skill_id
    && item.updated_at === editingSource.updated_at && item.status === SKILL_STATUS_PROPOSED);
  const skillInput = {
    title: skillDraftTitle.trim(),
    steps: skillDraftSteps.trim(),
  };
  const skillProblemsList = skillProblems(skillInput.title, skillInput.steps);

  const distillRequest: DistillRequest = {
    sources,
    budget: {
      max_total_bytes: Number(budget.max_total_bytes),
      max_candidates: Number(budget.max_candidates),
      deadline_ms: Number(budget.deadline_ms),
    },
    platform: platform.trim(),
    license: license.trim(),
    topics: parseTopics(topicsText),
  };
  const distillJson = JSON.stringify(distillRequest);
  const distillProblems = distillRequestProblems(distillRequest);
  const distillPreviewCurrent = distillPreview !== null && distillPreview.json === distillJson;

  const exportChoices = mergeExportChoices(exportOptions ?? [], extraExport);
  const exportRequest: ExportRequest = {
    references: exportChoices.filter(c => selected.has(refKey(c.reference))).map(c => c.reference),
    include_evidence_content: includeEvidence,
  };
  const exportJson = JSON.stringify(exportRequest);
  const exportPreviewCurrent = exportPreview !== null && exportPreview.json === exportJson;
  const exportNeedsAck = exportPreview?.preview.contains_private_content === true;

  // ------------------------------------------------------------- actions
  const initialize = () => {
    void run('Initialize knowledge store', async () => {
      const next = await knowledgeApi.initialize({ ui_event_id: newUiEventId() });
      if (mounted.current) setStatus(next);
    });
  };
  const rebuildIndex = () => {
    void run('Rebuild index', async () => {
      const next = await knowledgeApi.rebuildIndex();
      if (mounted.current) {
        setStatus(next);
        setNotice('Index rebuilt from the encrypted catalog.');
      }
    });
  };
  const listRecords = (offset: number) => {
    const filter: KnowledgeListFilter = { kinds: orderedKinds, state: listState, offset, limit: LIST_LIMIT };
    void run('List records', async () => {
      const view = await knowledgeApi.list(filter);
      if (mounted.current) setResults({ type: 'list', view, filter });
    });
  };
  const search = () => {
    const q = text.trim();
    if (!q) return;
    if (scalarLength(q) > MAX_QUERY_SCALARS) {
      setError(`Search text is limited to ${MAX_QUERY_SCALARS} characters.`);
      return;
    }
    const query: KnowledgeQuery = {
      text: q,
      mode: effectiveMode,
      platform: platform.trim(),
      trusted_source: effectiveMode === 'current' ? trusted : null,
      kinds: orderedKinds,
      limit: SEARCH_LIMIT,
    };
    void run('Search', async () => {
      const view = await knowledgeApi.search(query);
      if (mounted.current) setResults({ type: 'search', view, query });
    });
  };
  const openRecord = (reference: RecordRef) => {
    void run('Open record', async () => {
      const next = await knowledgeApi.detail(reference.logical_id, reference.revision);
      if (!mounted.current) return;
      setDetail(next);
      setTab('detail');
    });
  };
  const confirmReject = () => {
    const dialog = rejectDialog;
    if (!dialog) return;
    const reason = dialog.reason.trim();
    if (!reason || scalarLength(reason) > MAX_REASON_SCALARS) return;
    void run('Reject', async () => {
      const next = await knowledgeApi.reject({ target: dialog.target, reason, ui_event_id: newUiEventId() });
      if (!mounted.current) return;
      setRejectDialog(null);
      setDetail(next);
      setNotice('An Invalidation record was appended. The rejected record stays readable for audit.');
      void loadStatus();
    });
  };
  const confirmRevoke = () => {
    const dialog = revokeDialog;
    if (!dialog) return;
    void run('Revoke approval', async () => {
      const next = await knowledgeApi.revokeApproval({ approved: dialog.approved, ui_event_id: newUiEventId() });
      if (!mounted.current) return;
      setRevokeDialog(null);
      setDetail(next);
      setNotice('The approval was revoked by an appended Invalidation record.');
      void loadStatus();
    });
  };
  const addToExport = (reference: RecordRef) => {
    setExtraExport(list => (list.some(r => refKey(r) === refKey(reference)) ? list : [...list, reference]));
    setSelected(s => new Set([...s, refKey(reference)]));
    setTab('export');
  };

  const addPasted = () => {
    if (!pasteLabel.trim() || !pasteText.trim()) return;
    setSources(list => [...list, { kind: 'pasted_text', label: pasteLabel.trim(), text: pasteText }]);
    setPasteLabel('');
    setPasteText('');
  };
  const addLocalFile = () => {
    if (!fileRoot || !filePath.trim()) return;
    setSources(list => [...list, { kind: 'local_file', root: fileRoot, path: filePath.trim() }]);
    setFilePath('');
  };
  const previewDistill = () => {
    if (distillProblems.length > 0) return;
    const snapshot = JSON.parse(distillJson) as DistillRequest;
    void run('Preview distillation', async () => {
      const preview = await knowledgeApi.distillPreview(snapshot);
      if (mounted.current) setDistillPreview({ json: distillJson, request: snapshot, hash: preview.request_sha256 });
    });
  };
  const confirmDistill = () => {
    const preview = distillPreview;
    if (!preview || preview.json !== distillJson) return;
    void run('Run distillation', async () => {
      const result = await knowledgeApi.distill(preview.request, { request_sha256: preview.hash, ui_event_id: newUiEventId() });
      if (!mounted.current) return;
      setReport(result);
      setDistillConfirm(false);
      setDistillPreview(null);
      void loadStatus();
      void loadRuns();
    });
  };

  const previewExport = () => {
    if (exportRequest.references.length === 0 || exportRequest.references.length > MAX_EXPORT_REFS) return;
    const snapshot = JSON.parse(exportJson) as ExportRequest;
    void run('Preview export', async () => {
      const preview = await knowledgeApi.exportPreview(snapshot);
      if (!mounted.current) return;
      setExportPreview({ json: exportJson, request: snapshot, preview });
      setAckPrivate(false);
      setBundle(null);
    });
  };
  const confirmExport = () => {
    const preview = exportPreview;
    if (!preview || preview.json !== exportJson) return;
    if (preview.preview.contains_private_content && !ackPrivate) return;
    void run('Export', async () => {
      const result = await knowledgeApi.export({
        request: preview.request,
        request_sha256: preview.preview.request_sha256,
        ui_event_id: newUiEventId(),
        acknowledged_private: ackPrivate,
      });
      if (!mounted.current) return;
      setBundle(result);
      setExportConfirm(false);
    });
  };

  const dialogKeys = (e: ReactKeyboardEvent<HTMLDivElement>, close: () => void) => {
    if (e.key === 'Escape') close();
  };

  // ------------------------------------------------------------- render pieces
  const header = (
    <div className="main-header">
      <h2>Knowledge</h2>
      <div className="main-header-actions kn-header-actions">
        <button className="btn btn-secondary btn-sm" onClick={() => { void loadStatus(); }} disabled={isBusy}>
          Refresh status
        </button>
      </div>
    </div>
  );

  const statusSection = (
    <section className="settings-section" aria-labelledby="kn-status-title">
      <div className="settings-section-header" id="kn-status-title">Knowledge in this vault</div>
      <div className="settings-section-body">
        {statusError && <div className="ct-alert" role="alert">{statusError}</div>}
        {!status && !statusError && <p className="ct-muted">Reading the knowledge status…</p>}
        {status && (
          <>
            <div className="ct-row" data-kn="status">
              <Chip tone={status.initialized ? 'ok' : 'warn'} kn="initialized">
                {status.initialized ? 'Initialized' : 'Not initialized'}
              </Chip>
              <Chip tone={status.index === 'fresh' ? 'ok' : 'warn'} kn="index-state">{INDEX_LABEL[status.index] ?? status.index}</Chip>
              <span className="ct-muted">{status.catalog_entries} catalog entries</span>
            </div>
            <details className="record-details"><summary>Record breakdown and indexing method</summary>
            <p className="kn-method" data-kn="method">
              Method: <code>{status.method}</code> — deterministic extraction; no model and no network are used.
            </p>
            <table className="ct-table" data-kn="counts">
              <thead>
                <tr><th scope="col">Kind</th><th scope="col">Records</th><th scope="col">Active</th></tr>
              </thead>
              <tbody>
                {KIND_FILTERS.map(k => (
                  <tr key={k.kind} data-kn="count-row" data-kind={k.kind}>
                    <td>{kindLabel(k.kind)}</td>
                    <td>{status.counts[k.kind] ?? 0}</td>
                    <td>{status.active_counts[k.kind] ?? 0}</td>
                  </tr>
                ))}
              </tbody>
            </table></details>
            {!status.initialized && (
              <div className="ct-banner" role="note" data-kn="init-banner">
                The knowledge store is not initialized in this vault. Initializing writes its encrypted catalog; it
                imports nothing.{' '}
                <button className="btn btn-primary btn-sm" onClick={initialize} disabled={isBusy}>
                  Initialize knowledge store
                </button>
              </div>
            )}
            {status.initialized && status.index !== 'fresh' && (
              <div className="ct-banner" role="note" data-kn="index-banner">
                The search index is {status.index}: search stays refused until you
                rebuild it from the intact catalog. Search never rebuilds it on its
                own.{' '}
                <button className="btn btn-secondary btn-sm" onClick={rebuildIndex} disabled={isBusy}>
                  {busy === 'Rebuild index' ? 'Rebuilding…' : 'Rebuild index'}
                </button>
              </div>
            )}
            {status.residuals.some(residual => residual.trim().length > 0) && (
              <details className="ct-details">
                <summary>Known limits of the knowledge store</summary>
                <ul className="ct-list">{status.residuals.filter(residual => residual.trim().length > 0).map((residual, i) => <li key={i}>{residual}</li>)}</ul>
              </details>
            )}
          </>
        )}
      </div>
    </section>
  );

  const explorer = (
    <div role="tabpanel" id="kn-panel-explorer" aria-labelledby="kn-tab-explorer" data-kn="panel-explorer">
      <section className="settings-section" aria-labelledby="kn-search-title">
        <div className="settings-section-header" id="kn-search-title">Search and browse</div>
        <div className="settings-section-body">
          <div className="ct-row">
            <input
              type="text"
              className="kn-input kn-grow"
              placeholder="Search terms (lexical match)…"
              value={text}
              onChange={e => setText(e.target.value)}
              onKeyDown={e => { if (e.key === 'Enter') search(); }}
              aria-label="Knowledge search text"
              maxLength={1024}
            />
            <button className="btn btn-primary" onClick={search} disabled={isBusy || !initialized || !text.trim()}>
              Search
            </button>
            <button className="btn btn-secondary" onClick={() => listRecords(0)} disabled={isBusy || !initialized}>
              List records
            </button>
          </div>
          <div className="ct-row">
            <label className="ct-inline-label">
              Recall mode
              <select value={effectiveMode} onChange={e => setMode(e.target.value as RecallMode)} aria-label="Recall mode">
                <option value="historical">Historical (audit only)</option>
                <option value="current" disabled={!trusted}>Current (needs exact file identity)</option>
              </select>
            </label>
            <label className="ct-inline-label">
              Platform
              <input type="text" className="kn-input kn-short" value={platform} onChange={e => setPlatform(e.target.value)} aria-label="Platform" />
            </label>
            <label className="ct-inline-label">
              List state
              <select value={listState} onChange={e => setListState(e.target.value as ListState)} aria-label="List state filter">
                {LIST_STATES.map(s => <option key={s.id} value={s.id}>{s.label}</option>)}
              </select>
            </label>
          </div>
          <p className="ct-muted" data-kn="mode-note">
            Current mode returns only records bound to an exact file identity (source id, version, commit and file
            digest) that you supply. Without it the Explorer searches in historical audit mode: results may be stale,
            revoked or contradictory and are shown for audit only. Matching is lexical, not semantic.
          </p>
          <fieldset className="ct-fieldset" aria-label="Kind filters">
            <legend>Kinds (none ticked = all)</legend>
            <div className="ct-row">
              {KIND_FILTERS.map(k => (
                <label key={k.kind} className="ct-check" data-kn="kind-filter">
                  <input
                    type="checkbox"
                    checked={kinds.includes(k.kind)}
                    onChange={e => {
                      const checked = e.target.checked;
                      setKinds(list => (checked ? [...list, k.kind] : list.filter(x => x !== k.kind)));
                    }}
                    aria-label={`Filter ${k.label}`}
                  />
                  <span>{k.label}</span>
                </label>
              ))}
            </div>
          </fieldset>
          <details className="ct-details">
            <summary>Exact file identity for current mode (optional)</summary>
            <div className="kn-grid">
              {(['source_id', 'source_version', 'source_commit', 'file_digest'] as const).map(field => (
                <label key={field} className="ct-inline-label">
                  {field.replace('_', ' ')}
                  <input
                    type="text"
                    className="kn-input"
                    value={sourceDraft[field]}
                    onChange={e => {
                      const value = e.target.value;
                      setSourceDraft(s => ({ ...s, [field]: value }));
                    }}
                    aria-label={`Trusted ${field.replace('_', ' ')}`}
                  />
                </label>
              ))}
            </div>
          </details>
        </div>
      </section>

      <section className="settings-section" aria-labelledby="kn-results-title" data-kn="results">
        <div className="settings-section-header" id="kn-results-title">
          {results?.type === 'search' ? `Search results (${results.view.hits.length})` : results ? `Records (${results.view.total})` : 'Records'}
        </div>
        <div className="settings-section-body">
          {!initialized && <p className="ct-muted">Initialize the knowledge store to browse records.</p>}
          {results?.type === 'search' && (
            <>
              <p className="ct-muted" data-kn="search-note">{results.view.note}</p>
              <p className="ct-muted" data-kn="normalization">
                Normalization: {results.view.normalization.algorithm} · terms {results.view.normalization.terms.join(', ') || 'none'}
                {results.view.normalization.declared_aliases_used.length ? ` · aliases ${results.view.normalization.declared_aliases_used.join(', ')}` : ''}
              </p>
              {results.view.index !== 'fresh' && (
                <p className="ct-warn-text" data-kn="search-index">{INDEX_LABEL[results.view.index] ?? results.view.index}</p>
              )}
              {results.query.mode === 'historical' && (
                <p className="ct-warn-text" data-kn="historical-label">Historical audit results — not current guidance.</p>
              )}
            </>
          )}
          {results && (results.type === 'search' ? results.view.hits : results.view.items).length === 0 && (
            <p className="ct-muted">No records match.</p>
          )}
          {results && (
            <ul className="kn-hits" data-kn="hits">
              {(results.type === 'search' ? results.view.hits : results.view.items).map(hit => (
                <HitCard key={refKey(hit.reference)} hit={hit} onOpen={openRecord} disabled={isBusy} />
              ))}
            </ul>
          )}
          {results?.type === 'list' && results.view.total > LIST_LIMIT && (
            <div className="ct-row">
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => listRecords(Math.max(0, results.view.offset - LIST_LIMIT))}
                disabled={isBusy || results.view.offset === 0}
              >
                Previous page
              </button>
              <span className="ct-muted">
                {results.view.offset + 1}–{results.view.offset + results.view.items.length} of {results.view.total}
              </span>
              <button
                className="btn btn-secondary btn-sm"
                onClick={() => listRecords(results.view.offset + LIST_LIMIT)}
                disabled={isBusy || results.view.offset + results.view.items.length >= results.view.total}
              >
                Next page
              </button>
            </div>
          )}
        </div>
      </section>
    </div>
  );

  const detailBody = (d: KnowledgeDetailView): ReactNode => {
    const body = d.body;
    switch (body.kind) {
      case 'evidence':
        return (
          <div data-kn="body-evidence">
            <p className="ct-muted">
              Evidence kind: {EVIDENCE_KIND_LABEL[body.evidence_kind] ?? body.evidence_kind} · content SHA-256 <code>{body.content_sha256}</code>
            </p>
            <p className="ct-muted">Content from the source (untrusted text){body.truncated ? ' — truncated at the display bound' : ''}:</p>
            <pre className="ct-pre" data-kn="evidence-content">{body.content}</pre>
          </div>
        );
      case 'candidate':
        return (
          <div data-kn="body-candidate">
            <p className="ct-muted">Statement (extracted from the source; untrusted text):</p>
            <p className="kn-statement" data-kn="statement">{body.statement}</p>
            <p className="ct-muted">Cited evidence ({body.evidence.length}):</p>
            <ul className="ct-list" data-kn="citations">
              {body.evidence.map(r => <li key={refKey(r)}><RefButton reference={r} onOpen={openRecord} disabled={isBusy} /></li>)}
            </ul>
          </div>
        );
      case 'verified_pattern':
        return (
          <div data-kn="body-verified">
            <p className="ct-muted">Statement (untrusted text):</p>
            <p className="kn-statement" data-kn="statement">{body.statement}</p>
            <p className="ct-muted">From candidate: <RefButton reference={body.candidate} onOpen={openRecord} disabled={isBusy} /></p>
            <p className="ct-muted">Check records ({body.checks.length}):</p>
            <ul className="ct-list">
              {body.checks.map(r => <li key={refKey(r)}><RefButton reference={r} onOpen={openRecord} disabled={isBusy} /></li>)}
            </ul>
          </div>
        );
      case 'approved_procedure':
        return (
          <div data-kn="body-approved">
            <p className="ct-muted">Approves pattern: <RefButton reference={body.pattern} onOpen={openRecord} disabled={isBusy} /></p>
            <p className="ct-muted">Explicit UI approval evidence: <RefButton reference={body.approval_evidence} onOpen={openRecord} disabled={isBusy} /></p>
            <p className="ct-muted">Outcome evidence ({body.outcome_evidence.length}):</p>
            <ul className="ct-list">
              {body.outcome_evidence.map(r => <li key={refKey(r)}><RefButton reference={r} onOpen={openRecord} disabled={isBusy} /></li>)}
            </ul>
          </div>
        );
      case 'invalidation':
        return (
          <div data-kn="body-invalidation">
            <p className="ct-muted">Invalidates: <RefButton reference={body.target} onOpen={openRecord} disabled={isBusy} /></p>
            <p className="ct-muted">Reason (untrusted text):</p>
            <p className="kn-statement">{body.reason}</p>
          </div>
        );
      default:
        return <p className="ct-muted">Unrecognised record body.</p>;
    }
  };

  const revokeTarget = (d: KnowledgeDetailView): RecordRef | null =>
    d.kind === 'approved_procedure' ? d.reference : d.verification?.approval ?? null;

  const detailPanel = (
    <div role="tabpanel" id="kn-panel-detail" aria-labelledby="kn-tab-detail" data-kn="panel-detail">
      {!detail ? (
        <div className="empty-state"><p>Open a record from the Explorer to see its detail.</p></div>
      ) : (
        <>
          <section className="settings-section" aria-labelledby="kn-detail-title" data-kn="detail">
            <div className="settings-section-header" id="kn-detail-title">{kindLabel(detail.kind)} {detail.reference.logical_id}</div>
            <div className="settings-section-body">
              <div className="ct-row">
                <Chip tone={detail.kind === 'approved_procedure' || detail.kind === 'verified_pattern' ? 'ok' : 'neutral'} kn="detail-kind">
                  {kindLabel(detail.kind)}
                </Chip>
                <StateBadges active={detail.active} contradictory={detail.contradictory} invalidated={detail.invalidated} />
                <span className="ct-muted" data-kn="detail-ref">
                  revision {detail.reference.revision} · digest <code>{detail.reference.content_digest}</code> · {formatTime(detail.timestamp_ms)}
                </span>
              </div>
              <SourceBadges source={detail.source} />
              <p className="ct-muted">
                Source commit <code>{shortDigest(detail.source.source_commit, 16)}</code>
                {detail.source.file_digest ? <> · file digest <code>{shortDigest(detail.source.file_digest, 16)}</code></> : ' · no file digest'}
                {detail.source.topics.length ? ` · topics ${detail.source.topics.join(', ')}` : ''}
              </p>
              <p className="ct-muted">Recorded by {detail.audit.actor}: {detail.audit.reason}</p>
              {detailBody(detail)}
            </div>
          </section>

          {detail.verification && (
            <section className="settings-section" aria-labelledby="kn-verif-title" data-kn="verification">
              <div className="settings-section-header" id="kn-verif-title">Verification (recorded Stage 4 runs)</div>
              <div className="settings-section-body">
                <div className="ct-row">
                  <span>Repetitions: {detail.verification.repetitions}</span>
                  <Chip tone={detail.verification.approved ? 'ok' : 'neutral'} kn="verification-approved">
                    {detail.verification.approved ? 'Approved for reuse by you' : 'Not approved for reuse'}
                  </Chip>
                  {detail.verification.approval && <RefButton reference={detail.verification.approval} onOpen={openRecord} disabled={isBusy} />}
                </div>
                <table className="ct-table">
                  <thead>
                    <tr><th scope="col">Case</th><th scope="col">Role</th><th scope="col">Exit code</th><th scope="col">Termination</th><th scope="col">Result</th></tr>
                  </thead>
                  <tbody>
                    {detail.verification.checks.map(c => (
                      <tr key={refKey(c.reference)} data-kn="check-row">
                        <td><code>{c.case}</code></td>
                        <td>{c.role}</td>
                        <td data-kn="check-exit">{checkExitLabel(c)}</td>
                        <td>{c.termination.replaceAll('_', ' ')}</td>
                        <td>{c.passed ? 'as expected' : 'not as expected'}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          )}

          <section className="settings-section" aria-labelledby="kn-history-title">
            <div className="settings-section-header" id="kn-history-title">History and links</div>
            <div className="settings-section-body">
              <p className="ct-muted">Revisions of {detail.reference.logical_id} (oldest first):</p>
              <div className="ct-row" data-kn="history">
                {detail.history.map(r => (
                  <button
                    key={refKey(r)}
                    className={`btn btn-secondary btn-sm ${r.revision === detail.reference.revision ? 'ct-selected' : ''}`}
                    onClick={() => openRecord(r)}
                    disabled={isBusy}
                    aria-label={`Open revision ${r.revision} of ${r.logical_id}`}
                    aria-pressed={r.revision === detail.reference.revision}
                  >
                    r{r.revision}
                  </button>
                ))}
              </div>
              {detail.edges.length === 0 ? <p className="ct-muted">No links.</p> : (
                <table className="ct-table" data-kn="edges">
                  <thead>
                    <tr><th scope="col">Direction</th><th scope="col">Relation</th><th scope="col">Record</th></tr>
                  </thead>
                  <tbody>
                    {detail.edges.map((edge, i) => (
                      <tr key={`${edge.direction}-${edge.relation}-${refKey(edge.target)}-${i}`} data-kn="edge" data-direction={edge.direction}>
                        <td>{edge.direction === 'incoming' ? 'incoming' : 'outgoing'}</td>
                        <td>{EDGE_LABEL[edge.relation] ?? edge.relation}</td>
                        <td><RefButton reference={edge.target} onOpen={openRecord} disabled={isBusy} /></td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
          </section>

          <section className="settings-section" aria-labelledby="kn-actions-title" data-kn="actions">
            <div className="settings-section-header" id="kn-actions-title">Actions (offered by the server for this record)</div>
            <div className="settings-section-body">
              {detail.allowed_actions.length === 0 && <p className="ct-muted">No actions are available for this record.</p>}
              <div className="ct-row">
                {detail.allowed_actions.includes('reject') && (
                  <button
                    className="btn btn-danger"
                    onClick={() => setRejectDialog({ target: detail.reference, reason: '', boundTo: refKey(detail.reference) })}
                    disabled={isBusy}
                  >
                    Reject…
                  </button>
                )}
                {detail.allowed_actions.includes('revoke_approval') && (
                  <button
                    className="btn btn-danger"
                    onClick={() => {
                      const target = revokeTarget(detail);
                      if (target) setRevokeDialog({ approved: target, boundTo: refKey(detail.reference) });
                    }}
                    disabled={isBusy || !revokeTarget(detail)}
                  >
                    Revoke approval…
                  </button>
                )}
                {detail.allowed_actions.includes('export') && (
                  <button className="btn btn-secondary" onClick={() => addToExport(detail.reference)} disabled={isBusy}>
                    Add to export
                  </button>
                )}
              </div>
              {detail.residuals.length > 0 && (
                <details className="ct-details">
                  <summary>Known limits of this record</summary>
                  <ul className="ct-list">{detail.residuals.map((r, i) => <li key={i}>{r}</li>)}</ul>
                </details>
              )}
            </div>
          </section>
        </>
      )}
    </div>
  );

  const normalizedLibraryQuery = libraryQuery.trim();
  const filteredSources = (learnSources ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.source_id, item.label, item.root, item.workspace));
  const filteredDistillerSources = sources.filter(item => item.kind === 'pasted_text'
    ? matchesLibrarySearch(normalizedLibraryQuery, item.label, item.text)
    : matchesLibrarySearch(normalizedLibraryQuery, item.root, item.path));
  const filteredInboxItems = (inboxItems ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.item_id, item.source_id, item.label, item.text, item.status, item.license, item.privacy, item.topics.join(' ')));
  const filteredCorrections = (corrections ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.correction_id, item.original_text, item.corrected_text, item.declared_type, item.status, item.workspace));
  const filteredProcedures = (skills ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.skill_id, item.title, item.steps, item.status, item.workspace, item.updated_at, item.origin_correction_id, item.status === 'proposed' ? 'draft' : ''));
  const filteredImportedSkills = (importedSkills ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.skill_key, item.catalog_id, item.name, item.category, item.description, item.status, item.requested_capabilities.join(' '), item.content, item.origin, item.version, item.updated_at, item.observed_tool_ids?.join(' '), item.origin === 'auto_skill' ? 'AutoSkill' : '', item.status === 'candidate' ? 'draft' : ''));
  const filteredDatasets = (datasets ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.dataset_id, item.base_sha256, item.status, item.workspace, item.tokenization, item.dupe_scan));
  const filteredAdapters = (adapters ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.adapter_id, item.adapter_sha256, item.base_sha256, item.status, item.label, item.workspace));
  const filteredPreferences = (preferences ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.pref_id, item.content, item.source, item.origin));
  const filteredTrainingJobs = (trainerLane?.jobs ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.job_id, item.dataset_id, item.base_sha256, item.base_artifact_path, item.workspace, item.status, item.backend_id, item.stage_notes.join(' '), item.adapter_sha256, item.adapter_path));
  const filteredDistillRuns = (runs ?? []).filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.run_id, item.timestamp_ms, item.evidence, item.candidates, item.excluded));
  const sourceSearchLoadedCount = (learnSources?.length ?? 0) + (inboxItems?.length ?? 0) + (corrections?.length ?? 0) + (skills?.length ?? 0) + (importedSkills?.length ?? 0) + (datasets?.length ?? 0) + (adapters?.length ?? 0) + (preferences?.length ?? 0);
  const sourceSearchMatchCount = filteredSources.length + filteredInboxItems.length + filteredCorrections.length + filteredProcedures.length + filteredImportedSkills.length + filteredDatasets.length + filteredAdapters.length + filteredPreferences.length;
  const sourceSearchMatchGroups = [filteredSources, filteredInboxItems, filteredCorrections, filteredProcedures, filteredImportedSkills, filteredDatasets, filteredAdapters, filteredPreferences].filter(items => items.length > 0).length;
  const trainingSearchLoadedCount = (trainerLane?.jobs.length ?? 0) + (trainerLane?.adapters.length ?? 0) + (trainerLane?.datasets.length ?? 0);
  const trainingSearchMatchCount = filteredTrainingJobs.length + (trainerLane?.adapters.filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.adapter_id, item.adapter_sha256, item.base_sha256, item.status, item.workspace)).length ?? 0) + (trainerLane?.datasets.filter(item => matchesLibrarySearch(normalizedLibraryQuery, item.dataset_id, item.base_sha256, item.status, item.workspace, item.tokenization)).length ?? 0);
  const renderLibrarySearch = (summary: string, description: string) => (
    <div className="kn-library-search" data-kn="library-search">
      <label className="kn-stack" htmlFor="kn-library-search-input">
        <span className="ct-muted">Search this knowledge workspace</span>
        <input
          id="kn-library-search-input"
          className="kn-input"
          type="search"
          value={libraryQuery}
          onChange={event => { setReviewOnly(false); setLibraryQuery(event.target.value); }}
          placeholder="Search sources, skills, procedures, training…"
          aria-label="Search knowledge lists"
          data-kn="library-search-input"
        />
      </label>
      <p className="ct-muted" data-kn="library-search-summary" role="status" aria-live="polite">{summary}</p>
      <p className="ct-muted" data-kn="library-search-description">{description}</p>
      {normalizedLibraryQuery && (
        <button className="btn btn-ghost btn-sm" type="button" onClick={() => setLibraryQuery('')} data-kn="library-search-clear">Clear search</button>
      )}
    </div>
  );

  const distiller = (
    <div role="tabpanel" id="kn-panel-distiller" aria-labelledby="kn-tab-distiller" data-kn="panel-distiller">
      <section className="settings-section" aria-labelledby="kn-sources-title">
        <div className="settings-section-header" id="kn-sources-title">Distiller — sources</div>
        <div className="settings-section-body">
          {renderLibrarySearch(
            normalizedLibraryQuery
              ? `Showing ${filteredDistillerSources.length + filteredDistillRuns.length} matching draft sources or distillation runs.`
              : `${sources.length} draft sources and ${(runs ?? []).length} distillation runs loaded.`,
            'Filters records already loaded in Distiller. It does not read additional files or change the source list.',
          )}
          <p className="kn-method" data-kn="distill-method">
            Method: <code>{status?.method ?? 'not reported yet'}</code>. Deterministic extraction of headings,
            docstrings and first lines — no model, no network. A run creates Evidence and Candidate records only;
            nothing is verified or approved by it. Held-out / evaluation material on the exclusion list is skipped and
            reported.
          </p>
          {sources.length === 0 ? <p className="ct-muted">No sources added.</p> : filteredDistillerSources.length === 0 && normalizedLibraryQuery ? <p className="ct-muted" data-kn="distill-sources-no-match">No draft sources match “{libraryQuery.trim()}”.</p> : (
            <ul className="ct-list" data-kn="sources">
              {filteredDistillerSources.map((s, i) => (
                <li key={i} data-kn="source" data-source-kind={s.kind}>
                  {s.kind === 'pasted_text'
                    ? <>Pasted text <strong>{s.label}</strong> ({scalarLength(s.text)} characters)</>
                    : <>Local file <code>{s.path}</code> in granted folder <code>{s.root}</code></>}{' '}
                  <button
                    className="btn btn-ghost btn-sm"
                    onClick={() => setSources(list => list.filter((_, j) => j !== i))}
                    disabled={isBusy}
                    aria-label={`Remove source ${i + 1}`}
                  >
                    Remove
                  </button>
                </li>
              ))}
            </ul>
          )}
          <fieldset className="ct-fieldset">
            <legend>Add pasted text</legend>
            <div className="kn-stack">
              <input type="text" className="kn-input" placeholder="Label" value={pasteLabel} onChange={e => setPasteLabel(e.target.value)} aria-label="Pasted source label" maxLength={512} />
              <textarea className="kn-textarea" rows={5} value={pasteText} onChange={e => setPasteText(e.target.value)} aria-label="Pasted source text" />
              <div className="ct-row">
                <button className="btn btn-secondary" onClick={addPasted} disabled={isBusy || !pasteLabel.trim() || !pasteText.trim() || sources.length >= DISTILL_LIMITS.sources}>
                  Add pasted text
                </button>
              </div>
            </div>
          </fieldset>
          <fieldset className="ct-fieldset">
            <legend>Add a local file from a granted folder</legend>
            {grantError && <p className="ct-warn-text">{grantError}</p>}
            {grantedRoots && grantedRoots.length === 0 && !grantError && (
              <p className="ct-muted">No granted folders. Grant a folder in Settings first; no grant is created here.</p>
            )}
            <div className="ct-row">
              <label className="ct-inline-label">
                Granted folder
                <select value={fileRoot} onChange={e => setFileRoot(e.target.value)} aria-label="Granted folder" disabled={!grantedRoots?.length}>
                  {(grantedRoots ?? []).map(r => <option key={r} value={r}>{r}</option>)}
                </select>
              </label>
              <input type="text" className="kn-input kn-grow" placeholder="relative/path/inside/folder.md" value={filePath} onChange={e => setFilePath(e.target.value)} aria-label="Relative file path" />
              <button className="btn btn-secondary" onClick={addLocalFile} disabled={isBusy || !fileRoot || !filePath.trim() || sources.length >= DISTILL_LIMITS.sources}>
                Add local file
              </button>
            </div>
            <p className="ct-muted">The folder is re-checked against your grants before hashing and before the run. On Windows local files are reported as unreadable (fd-safe capture is Linux-only); pasted text works everywhere.</p>
          </fieldset>
          <fieldset className="ct-fieldset">
            <legend>Budget and labels</legend>
            <div className="kn-grid">
              <label className="ct-inline-label">
                Max total bytes (≤ {DISTILL_LIMITS.maxTotalBytes})
                <input type="number" className="kn-input" min={1} max={DISTILL_LIMITS.maxTotalBytes} value={budget.max_total_bytes} onChange={e => { const v = e.target.value; setBudget(b => ({ ...b, max_total_bytes: v })); }} aria-label="Max total bytes" />
              </label>
              <label className="ct-inline-label">
                Max candidates (≤ {DISTILL_LIMITS.maxCandidates})
                <input type="number" className="kn-input" min={1} max={DISTILL_LIMITS.maxCandidates} value={budget.max_candidates} onChange={e => { const v = e.target.value; setBudget(b => ({ ...b, max_candidates: v })); }} aria-label="Max candidates" />
              </label>
              <label className="ct-inline-label">
                Deadline ms (≤ {DISTILL_LIMITS.deadlineMs})
                <input type="number" className="kn-input" min={1} max={DISTILL_LIMITS.deadlineMs} value={budget.deadline_ms} onChange={e => { const v = e.target.value; setBudget(b => ({ ...b, deadline_ms: v })); }} aria-label="Deadline ms" />
              </label>
              <label className="ct-inline-label">
                Platform
                <input type="text" className="kn-input" value={platform} onChange={e => setPlatform(e.target.value)} aria-label="Distill platform" />
              </label>
              <label className="ct-inline-label">
                Licence (your declaration)
                <input type="text" className="kn-input" value={license} onChange={e => setLicense(e.target.value)} aria-label="Licence" />
              </label>
              <label className="ct-inline-label">
                Topics (comma separated, ≤ {DISTILL_LIMITS.topics})
                <input type="text" className="kn-input" value={topicsText} onChange={e => setTopicsText(e.target.value)} aria-label="Topics" />
              </label>
            </div>
          </fieldset>
          {distillProblems.length > 0 && (
            <ul className="ct-reasons" data-kn="distill-problems" aria-label="Why Preview is disabled">
              {distillProblems.map(p => <li key={p}>{p}</li>)}
            </ul>
          )}
          <div className="ct-row">
            <button className="btn btn-secondary" onClick={previewDistill} disabled={isBusy || !initialized || distillProblems.length > 0}>
              Preview
            </button>
            <button
              className="btn btn-primary"
              onClick={() => setDistillConfirm(true)}
              disabled={isBusy || !distillPreviewCurrent}
              data-kn="distill-run"
            >
              Run…
            </button>
            {distillPreview && !distillPreviewCurrent && <span className="ct-warn-text" data-kn="distill-preview-stale">The sources changed since the preview; preview again.</span>}
          </div>
          {distillPreview && distillPreviewCurrent && (
            <div className="kn-plan" data-kn="distill-plan">
              <strong>Plan</strong>
              <ul className="ct-list">
                {distillPreview.request.sources.map((s, i) => (
                  <li key={i}>{s.kind === 'pasted_text' ? `Pasted text "${s.label}"` : `Local file ${s.path} in ${s.root}`}</li>
                ))}
              </ul>
              <p className="ct-muted">
                Budget {distillPreview.request.budget.max_total_bytes} bytes · {distillPreview.request.budget.max_candidates} candidates ·{' '}
                {distillPreview.request.budget.deadline_ms} ms · platform {distillPreview.request.platform} · licence {distillPreview.request.license}
                {distillPreview.request.topics.length ? ` · topics ${distillPreview.request.topics.join(', ')}` : ''}
              </p>
              <p className="ct-muted ct-hashes">Request hash <code data-kn="distill-hash">{distillPreview.hash}</code></p>
            </div>
          )}
        </div>
      </section>

      {report && (
        <section className="settings-section" aria-labelledby="kn-report-title" data-kn="report">
          <div className="settings-section-header" id="kn-report-title">Distillation run {shortDigest(report.run_id, 16)}</div>
          <div className="settings-section-body">
            <p className="kn-method" data-kn="report-method">Method: <code>{report.method}</code></p>
            <div className="ct-row">
              <span>{report.evidence.length} evidence record{report.evidence.length === 1 ? '' : 's'}</span>
              <span>{report.candidates.length} candidate{report.candidates.length === 1 ? '' : 's'}</span>
              <span>{report.excluded.length} excluded</span>
              <span className="ct-muted">{report.elapsed_ms} ms</span>
              {report.budget_exhausted && <Chip tone="warn" kn="budget-exhausted">Budget exhausted — the run stopped early</Chip>}
            </div>
            <p className="ct-muted">Candidates are unverified extracts. They become verified patterns only through a Stage 4 verification run, and approved procedures only through your explicit approval.</p>
            {report.candidates.length > 0 && (
              <ol className="kn-candidates" data-kn="candidates">
                {report.candidates.map(c => (
                  <li key={refKey(c.reference)} data-kn="candidate">
                    <div className="kn-statement" data-kn="candidate-statement">{c.statement}</div>
                    <div className="ct-muted" data-kn="citation">
                      Cites <RefButton reference={c.citation.evidence} onOpen={openRecord} disabled={isBusy} /> bytes {c.citation.start}–{c.citation.end}:
                    </div>
                    <blockquote className="kn-excerpt" data-kn="citation-excerpt">{c.citation.excerpt}</blockquote>
                  </li>
                ))}
              </ol>
            )}
            {report.excluded.length > 0 && (
              <div data-kn="excluded">
                <strong>Excluded sources (reported, never silently dropped)</strong>
                <ul className="ct-list">
                  {report.excluded.map((x, i) => (
                    <li key={i} data-kn="excluded-item" data-reason={x.reason}>
                      <strong>{x.label}</strong> — {exclusionLabel(x.reason)}
                    </li>
                  ))}
                </ul>
              </div>
            )}
            {report.possible_contradictions.length > 0 && (
              <div data-kn="contradictions">
                <strong>Possible contradictions (heuristic)</strong>
                <ul className="ct-list">
                  {report.possible_contradictions.map((c, i) => (
                    <li key={i} data-kn="contradiction">
                      <RefButton reference={c.candidate} onOpen={openRecord} disabled={isBusy} /> vs{' '}
                      <RefButton reference={c.existing} onOpen={openRecord} disabled={isBusy} />{' '}
                      <span className="ct-muted">— heuristic rule <code>{c.rule}</code>; a Contradicting link was added and nothing was invalidated.</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <p className="ct-muted">Run summary record: <RefButton reference={report.summary} onOpen={openRecord} disabled={isBusy} /></p>
          </div>
        </section>
      )}

      <section className="settings-section" aria-labelledby="kn-runs-title">
        <div className="settings-section-header" id="kn-runs-title">Past distillation runs</div>
        <div className="settings-section-body">
          {runsError && <p className="ct-warn-text">{runsError}</p>}
          {runs === null && !runsError && <p className="ct-muted">{initialized ? 'Loading…' : 'Initialize the knowledge store first.'}</p>}
          {runs && runs.length === 0 && <p className="ct-muted">No runs recorded.</p>}
          {runs && runs.length > 0 && filteredDistillRuns.length === 0 && normalizedLibraryQuery && <p className="ct-muted" data-kn="distill-runs-no-match">No distillation runs match “{libraryQuery.trim()}”.</p>}
          {runs && filteredDistillRuns.length > 0 && (
            <table className="ct-table" data-kn="runs">
              <thead>
                <tr><th scope="col">Run</th><th scope="col">When</th><th scope="col">Evidence</th><th scope="col">Candidates</th><th scope="col">Excluded</th></tr>
              </thead>
              <tbody>
                {filteredDistillRuns.map(r => (
                  <tr key={r.run_id}>
                    <td><code>{shortDigest(r.run_id, 16)}</code></td>
                    <td>{formatTime(r.timestamp_ms)}</td>
                    <td>{r.evidence}</td>
                    <td>{r.candidates}</td>
                    <td>{r.excluded}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </section>
    </div>
  );

  const exportPanel = (
    <div role="tabpanel" id="kn-panel-export" aria-labelledby="kn-tab-export" data-kn="panel-export">
      <section className="settings-section" aria-labelledby="kn-export-title">
        <div className="settings-section-header" id="kn-export-title">Export verified knowledge</div>
        <div className="settings-section-body">
          <p className="ct-honest" data-kn="training-export">Training export: disabled — separate consent and licence review required.</p>
          <p className="ct-muted">
            Only active, non-contradictory verified patterns and approved procedures can be exported; anything else is
            refused with a reason. The file is offered to you as a download; UnoOne writes nothing outside the vault.
          </p>
          {!initialized && <p className="ct-muted">Initialize the knowledge store first.</p>}
          {initialized && exportOptions === null && <p className="ct-muted">Loading exportable records…</p>}
          {exportChoices.length === 0 && exportOptions !== null && <p className="ct-muted">No verified patterns or approved procedures yet.</p>}
          {exportChoices.length > 0 && (
            <fieldset className="ct-fieldset">
              <legend>Select records (at most {MAX_EXPORT_REFS})</legend>
              {exportChoices.map(c => (
                <label key={refKey(c.reference)} className="ct-check" data-kn="export-choice">
                  <input
                    type="checkbox"
                    checked={selected.has(refKey(c.reference))}
                    onChange={e => {
                      const checked = e.target.checked;
                      setSelected(s => {
                        const next = new Set(s);
                        if (checked) next.add(refKey(c.reference)); else next.delete(refKey(c.reference));
                        return next;
                      });
                    }}
                    aria-label={`Select ${refLabel(c.reference)} for export`}
                  />
                  <span>
                    {kindLabel(c.reference.kind)} — {c.title}
                    {c.hit?.contradictory ? ' (contradictory)' : ''}{c.hit?.invalidated ? ' (invalidated)' : ''}
                  </span>
                </label>
              ))}
            </fieldset>
          )}
          <label className="ct-check">
            <input type="checkbox" checked={includeEvidence} onChange={e => setIncludeEvidence(e.target.checked)} aria-label="Include evidence content" />
            <span>Include evidence content (private source text; needs your acknowledgement)</span>
          </label>
          <div className="ct-row">
            <button
              className="btn btn-secondary"
              onClick={previewExport}
              disabled={isBusy || exportRequest.references.length === 0 || exportRequest.references.length > MAX_EXPORT_REFS}
            >
              Preview export
            </button>
            <button
              className="btn btn-primary"
              onClick={() => setExportConfirm(true)}
              disabled={isBusy || !exportPreviewCurrent || (exportNeedsAck && !ackPrivate) || (exportPreview?.preview.items.length ?? 0) === 0}
              data-kn="export-open"
            >
              Export…
            </button>
            {exportPreview && !exportPreviewCurrent && <span className="ct-warn-text" data-kn="export-preview-stale">The selection changed since the preview; preview again.</span>}
          </div>
          {exportPreview && exportPreviewCurrent && (
            <div className="kn-plan" data-kn="export-preview">
              <strong>Will export ({exportPreview.preview.items.length})</strong>
              <ul className="ct-list" data-kn="export-items">
                {exportPreview.preview.items.map(item => (
                  <li key={refKey(item.reference)} data-kn="export-item">{kindLabel(item.kind)} — {item.title} · licence {item.licence}</li>
                ))}
              </ul>
              {exportPreview.preview.refused.length > 0 && (
                <>
                  <strong>Refused ({exportPreview.preview.refused.length})</strong>
                  <ul className="ct-list" data-kn="export-refused">
                    {exportPreview.preview.refused.map(([ref, reason]) => (
                      <li key={refKey(ref)} data-kn="export-refused-item">{refLabel(ref)} — {reason}</li>
                    ))}
                  </ul>
                </>
              )}
              <p className="ct-muted" data-kn="export-training">Training export (server): {exportPreview.preview.training_export || TRAINING_EXPORT_DISABLED}</p>
              <p className="ct-muted ct-hashes">Request hash <code data-kn="export-hash">{exportPreview.preview.request_sha256}</code></p>
              {exportNeedsAck && (
                <label className="ct-check" data-kn="export-ack">
                  <input type="checkbox" checked={ackPrivate} onChange={e => setAckPrivate(e.target.checked)} aria-label="Acknowledge private content" />
                  <span>I understand this export contains private content from my vault.</span>
                </label>
              )}
            </div>
          )}
          {bundle && (
            <div className="kn-plan" data-kn="export-bundle" role="status">
              <p>
                Export ready: {bundle.items} item{bundle.items === 1 ? '' : 's'}, schema <code>{bundle.schema}</code>, SHA-256{' '}
                <code data-kn="export-sha">{bundle.sha256}</code>.
              </p>
              <a
                className="btn btn-secondary"
                href={`data:application/json;charset=utf-8,${encodeURIComponent(bundle.json)}`}
                download={`unoone-knowledge-export-${bundle.sha256.slice(0, 12)}.json`}
                data-kn="export-download"
              >
                Download export JSON
              </a>
            </div>
          )}
        </div>
      </section>
    </div>
  );

  /** One honest share row: part of whole, integer floor %, and the
   * denominator always shown. Nothing rendered when the whole is 0 —
   * an empty lane reads "nothing on file yet", not a 0% or 100%. */
  const progressShareRow = (label: string, part: number, whole: number, kn: string) => {
    const pct = whole > 0 ? Math.floor((100 * part) / whole) : 0;
    return (
      <div className="kn-progress-row" data-kn={kn}>
        <span className="kn-progress-label">{label}</span>
        <span className="kn-progress-value" data-kn={`${kn}-value`}>
          {whole > 0 ? `${part} of ${whole} · ${pct}%` : 'nothing on file yet'}
        </span>
        <div className="kn-progress-bar" role="presentation">
          <div className="kn-progress-bar-fill" style={{ width: `${whole > 0 ? pct : 0}%` }} />
        </div>
      </div>
    );
  };

  const material = progress?.material;
  const weightStatus = progress?.weight_training.status ?? 'not_provisioned';
  const trainingPanel = localTrainingUi && (
    <section
      id="kn-panel-training"
      role="tabpanel"
      aria-labelledby="kn-tab-training"
      className="kn-panel"
      data-kn="training-panel"
    >
      <p className="ct-muted" data-kn="training-explainer">
        AutoLearn organizes reviewed material and approved corrections into a
        dataset; it does not train automatically. Runtime memory remains
        separate from model weights. A consented run may produce a candidate
        adapter; a passing evaluation does not activate it. The adapter must
        still be explicitly attached to its compatible base model.
      </p>
      <p className="ct-muted" data-kn="training-backend-limits">
        This build enables local CUDA QLoRA only (minimum 4 GiB free VRAM).
        CPU QLoRA is disabled because it has not passed a validated run here.
        Adapters are bound to the exact base-model digest; another model needs
        a compatible adapter or a new training run. The trainer runtime must
        also be provisioned and verified before a run can start.
      </p>
      {renderLibrarySearch(
        normalizedLibraryQuery
          ? `Showing ${trainingSearchMatchCount} matching training runs, adapters, or datasets (${trainingSearchLoadedCount} loaded).`
          : `${trainingSearchLoadedCount} training runs, adapters, and datasets loaded.`,
        'This local search filters records already loaded by the Training tab. It does not start, stop, or alter a training run.',
      )}
      {progressError && <div className="ct-alert" role="alert">{progressError}</div>}
      {!progress && !progressError && (
        <p className="ct-muted" data-kn="progress-loading">Reading your teaching summary…</p>
      )}
      {progress && material && (
        <>
          <section className="kn-card kn-training-hero" aria-label="Teaching summary" data-kn="progress-hero">
            <h3 data-kn="progress-hero-title">What you have taught so far</h3>
            <div className="kn-progress-tiles" data-kn="progress-tiles">
              <div className="kn-progress-tile" data-kn="tile-staged">
                <strong data-kn="tile-staged-count">{material.inbox_total}</strong>
                <span>
                  {material.inbox_total === 1 ? 'staged item' : 'staged items'}
                  {material.inbox_near_duplicate_flagged > 0 &&
                    ` (${material.inbox_near_duplicate_flagged} flagged as near-duplicate)`}
                </span>
              </div>
              <div className="kn-progress-tile" data-kn="tile-corrections">
                <strong data-kn="tile-corrections-count">{material.corrections_approved}</strong>
                <span>corrections approved of {material.corrections_total} taught</span>
              </div>
              <div className="kn-progress-tile" data-kn="tile-skills">
                <strong data-kn="tile-skills-count">{material.skills_verified}</strong>
                <span>procedures verified of {material.skills_total} captured</span>
              </div>
              <div className="kn-progress-tile" data-kn="tile-preferences">
                <strong data-kn="tile-preferences-count">{material.preferences_total}</strong>
                <span>{material.preferences_total === 1 ? 'preference' : 'preferences'} saved</span>
              </div>
              <div className="kn-progress-tile" data-kn="tile-rows">
                <strong data-kn="tile-rows-count">{material.dataset_rows_total}</strong>
                <span>training examples in {material.datasets_ready_personal + material.datasets_ready_company} built dataset{material.datasets_ready_personal + material.datasets_ready_company === 1 ? '' : 's'}</span>
              </div>
            </div>
            <p className="ct-muted" data-kn="progress-weight-status">
              {weightStatus === 'not_provisioned'
                ? progress.weight_training.detail
                : `Training weight update: ${progress.weight_training.detail}`}
            </p>
          </section>
          <section className="kn-card" aria-label="Material readiness" data-kn="readiness-card">
            <h3>Material readiness</h3>
            <p className="ct-muted" data-kn="readiness-note">
              How much of what you taught has passed each step. Denominators are
              shown — a share only counts between things that are actually
              comparable, and an empty lane never shows a percentage.
            </p>
            {progressShareRow('Corrections approved', material.corrections_approved, material.corrections_total, 'readiness-corrections')}
            {progressShareRow('Procedures verified', material.skills_verified, material.skills_total, 'readiness-skills')}
            {progressShareRow('Staged items clear of duplicate flags', material.inbox_total - material.inbox_near_duplicate_flagged, material.inbox_total, 'readiness-inbox')}
            {progressShareRow('Sources gated for weight training', material.sources_training_eligible, material.sources_total, 'readiness-sources')}
            <p className="ct-muted" data-kn="readiness-workspace">
              Company scope so far: {material.sources_company} source{material.sources_company === 1 ? '' : 's'} · {material.datasets_ready_company} built dataset{material.datasets_ready_company === 1 ? '' : 's'} ·
              personal scope: {material.sources_personal} source{material.sources_personal === 1 ? '' : 's'} · {material.datasets_ready_personal} built dataset{material.datasets_ready_personal === 1 ? '' : 's'}.
              Company material never mixes into a personal training set.
            </p>
          </section>
          <section className="kn-card" aria-label="Teaching sessions" data-kn="sessions-card">
            <h3>Teaching sessions</h3>
            {weightStatus === 'not_provisioned' ? (
              <p className="ct-muted" data-kn="sessions-empty">
                Training runs and their measured results will appear here once
                the trainer is provisioned on this machine. Nothing is
                simulated in the meantime.
              </p>
            ) : (
              <p className="ct-muted" data-kn="sessions-consent">
                A training workload consent exists on this vault. Live run
                progress and measured learning results appear when a run
                starts on this machine.
              </p>
            )}
          </section>
          <section className="kn-card" aria-label="Trainer on this machine" data-kn="trainer-runtime-card">
            <h3>Trainer on this machine</h3>
            {!trainerLane && !trainerLaneError && (
              <p className="ct-muted" data-kn="trainer-runtime-loading">Reading the trainer lane…</p>
            )}
            {trainerLaneError && <div className="ct-alert" role="alert">{trainerLaneError}</div>}
            {trainerLane && (
              trainerLane.runtime.provisioned ? (
                <>
                <p className="ct-muted" data-kn="trainer-runtime-ok">
                  Verified trainer runtime: Python {trainerLane.runtime.python_version ?? ''} · torch {trainerLane.runtime.torch_build ?? ''} · {trainerLane.runtime.entries} signature-and-digest-checked files. Every run re-verifies the whole runtime before it starts; the runtime never reaches the network.
                </p>
                <p className="ct-muted" data-kn="trainer-base-scope">
                  The signed QLoRA worker currently supports the Gemma 4 E2B base family and matching architecture. A structural match is only a preflight; the selected model digest, dataset base digest, and candidate evaluation are still checked before an adapter can be registered.
                </p>
                </>
              ) : (
                <p className="ct-muted" data-kn="trainer-runtime-missing">
                  Trainer lane: {trainerLane.runtime.reason}. Your teaching material keeps organizing meanwhile; nothing is simulated.
                </p>
              )
            )}
          </section>
          <section className="kn-card" aria-label="Training consent" data-kn="trainer-consent-card">
            <h3>Training consent</h3>
            <p className="ct-muted" data-kn="trainer-consent-explainer">
              Starting a training run is a heavy, long workload on this machine, and loading the
              resulting adapter into your assistant changes how it answers. One explicit consent —
              recorded verbatim on your vault — covers both. It never covers file changes, network
              access or a new model download.
            </p>
            {trainerLane && (
              <>
                <p className="ct-muted" data-kn="trainer-consent-state">
                  {trainerLane.consent.present
                    ? `Consent recorded${trainerLane.consent.consented_at ? ` ${trainerLane.consent.consented_at}` : ''}. Revoking it never cancels a running run — cancellation stays explicit.`
                    : 'No training consent is recorded on this vault. A run cannot start without it.'}
                </p>
                <blockquote className="ct-muted" data-kn="trainer-consent-sentence">“{trainerLane.consent.sentence}”</blockquote>
                {trainerLane.consent.present
                  ? (trainerConsentConfirm === 'revoke' ? (
                    <div className="ct-row" data-kn="trainer-consent-revoke-confirm">
                      <span className="ct-muted">Revoke the training consent? Runs cannot start until it is granted again.</span>
                      <button className="btn btn-danger btn-sm" data-kn="trainer-consent-revoke-yes" onClick={() => void revokeTrainingConsent()} disabled={isBusy}>Revoke consent</button>
                      <button className="btn btn-secondary btn-sm" data-kn="trainer-consent-revoke-no" onClick={() => setTrainerConsentConfirm(null)} disabled={isBusy}>Cancel</button>
                    </div>
                  ) : (
                    <div className="ct-row">
                      <button className="btn btn-secondary btn-sm" data-kn="trainer-consent-revoke" onClick={() => setTrainerConsentConfirm('revoke')} disabled={isBusy}>Revoke training consent</button>
                    </div>
                  ))
                  : (trainerConsentConfirm === 'grant' ? (
                    <div className="ct-row" data-kn="trainer-consent-grant-confirm">
                      <span className="ct-muted">Grant this exact consent, recorded verbatim?</span>
                      <button className="btn btn-danger btn-sm" data-kn="trainer-consent-grant-yes" onClick={() => void grantTrainingConsent()} disabled={isBusy}>I authorize — record it</button>
                      <button className="btn btn-secondary btn-sm" data-kn="trainer-consent-grant-no" onClick={() => setTrainerConsentConfirm(null)} disabled={isBusy}>Cancel</button>
                    </div>
                  ) : (
                    <div className="ct-row">
                      <button className="btn btn-secondary btn-sm" data-kn="trainer-consent-review" onClick={() => setTrainerConsentConfirm('grant')} disabled={isBusy}>Review & grant training consent</button>
                    </div>
                  ))}
              </>
            )}
          </section>
          <section className="kn-card" aria-label="Training runs" data-kn="trainer-runs-card">
            <h3>Training runs</h3>
            {trainerLane && trainerLane.auto_tune_proposal && (
              <p className="ct-muted" data-kn="trainer-proposal">
                You have a built, ready dataset and no learned adapter yet. Pick it below and start a
                run whenever you want that material folded into a small, verifiable adapter — nothing
                starts on its own, ever.
              </p>
            )}
            {trainerLane && trainerLane.live_job && (
              <div className="ct-row" data-kn="trainer-live">
                <span className="ct-muted">Live run {trainerLane.live_job[0]} started {trainerLane.live_job[1]} — progress streams below and survives closing this tab.</span>
                {trainerCancelConfirm ? (
                  <>
                    <span className="ct-muted">Cancel the live run? The child is stopped and nothing registers.</span>
                    <button className="btn btn-danger btn-sm" data-kn="trainer-cancel-yes" onClick={() => void cancelTrainingJob()} disabled={isBusy}>Yes, cancel the run</button>
                    <button className="btn btn-secondary btn-sm" data-kn="trainer-cancel-no" onClick={() => setTrainerCancelConfirm(false)} disabled={isBusy}>No, keep running</button>
                  </>
                ) : (
                  <button className="btn btn-secondary btn-sm" data-kn="trainer-cancel" onClick={() => setTrainerCancelConfirm(true)} disabled={isBusy}>Cancel run</button>
                )}
              </div>
            )}
            {trainerLane && trainerLane.jobs.length === 0 && (
              <p className="ct-muted" data-kn="trainer-runs-empty">
                No run recorded yet. A run folds one built dataset into a small adapter, then the
                adapter must pass the pre-registered evaluation against the same model in the same
                conditions before anything registers.
              </p>
            )}
            {trainerLane && trainerLane.jobs.length > 0 && filteredTrainingJobs.length === 0 && normalizedLibraryQuery && (
              <p className="ct-muted" data-kn="trainer-runs-no-match">No training runs match “{libraryQuery.trim()}”.</p>
            )}
            <ul className="kn-list">
              {filteredTrainingJobs.slice().reverse().map(job => {
                const tail = (job.loss_tail ?? null) as TrainingProgressEvent | null;
                // Rust writes statuses LOWERCASE ('completed', 'eval_rejected' —
                // constants mirror training_job.rs). A completed run offers its
                // adapter; a gate-rejected run never does.
                const jobDone = job.status === JOB_STATUS_COMPLETED;
                const jobRejected = job.status === JOB_STATUS_EVAL_REJECTED;
                const verdict = (job.eval_verdict ?? null) as {
                  verdict_pass?: boolean;
                  verdict_summary?: string;
                  rows?: { name: string; observed: string; threshold: string; pass: boolean | null }[];
                } | null;
                const gateRows = verdict?.rows ?? [];
                const gatePassed = gateRows.filter(r => r.pass === true).length;
                const series = trainerLane?.loss_histories?.[job.job_id]
                  ?? (tail ? [tail] : []);
                return (
                <li key={job.job_id} className="kn-item" data-kn="trainer-job">
                  <p className="ct-muted" data-kn="trainer-job-head">
                    {job.job_id}{' '}
                    {jobDone && (
                      <span className="kn-status-chip ok" data-kn="trainer-job-status-ok">
                        <span aria-hidden="true">✓</span> passed gate
                      </span>
                    )}
                    {jobRejected && (
                      <span className="kn-status-chip bad" data-kn="trainer-job-status-rejected">
                        <span aria-hidden="true">✕</span> rejected by gate
                      </span>
                    )}{' '}
                    <span className="ct-muted">({job.status} · dataset {job.dataset_id} · base {job.base_sha256.slice(0, 12)}… · {job.workspace})</span>
                  </p>
                  {job.stage_notes.length > 0 && (
                    <p className="ct-muted" data-kn="trainer-job-notes">{job.stage_notes.slice(-3).join(' · ')}</p>
                  )}
                  {usableLossPoints(series).length >= 2 && (
                    <LearningChart events={series} hook="trainer-job-loss-chart" />
                  )}
                  {/* 2026-11-23 (owner butter directive): the live glanceable card —
                      fixed-axis loss curve, stage timeline, progress + ETA, and the
                      measured SmartTrain preflight replace the static status text. */}
                  <TrainingRunCard
                    jobId={job.job_id}
                    status={job.status}
                    datasetId={job.dataset_id}
                    baseSha={job.base_sha256}
                    backendId={job.backend_id || undefined}
                    stageNotes={job.stage_notes ?? []}
                    events={series as unknown as RunEvent[]}
                    live={['training', 'preparing', 'queued', 'converting', 'evaluating'].includes(job.status)}
                    onCancel={() => void cancelTrainingJob()}
                  />
                  {tail && (
                    <p className="ct-muted" data-kn="trainer-job-loss">
                      {tail.event === 'step' && typeof tail.step === 'number' && typeof tail.total === 'number' && typeof tail.loss === 'number'
                        ? `Loss at step ${tail.step} of ${tail.total}: ${tail.loss}`
                        : tail.event === 'error' && tail.error
                          ? `Honest failure: ${tail.error}`
                          : tail.event === 'start'
                            ? 'Run started on the trainer lane.'
                            : `Last event: ${tail.event}`}
                    </p>
                  )}
                  {(jobDone || jobRejected) && gateRows.length > 0 && (
                    <details className="kn-gate" data-kn="trainer-job-gate">
                      <summary>
                        Accuracy gate — {gatePassed} of {gateRows.length} checks passed
                        {verdict?.verdict_summary ? `: ${verdict.verdict_summary}` : ''}
                      </summary>
                      <table className="ct-table kn-gate-table" data-kn="trainer-job-gate-rows">
                        <thead>
                          <tr><th scope="col">Check</th><th scope="col">Observed</th><th scope="col">Threshold</th><th scope="col">Result</th></tr>
                        </thead>
                        <tbody>
                          {gateRows.map(r => (
                            <tr key={r.name}>
                              <td>{r.name}</td>
                              <td>{r.observed}</td>
                              <td>{r.threshold}</td>
                              <td className={r.pass === true ? 'kn-gate-pass' : r.pass === false ? 'kn-gate-fail' : 'kn-gate-na'}>
                                {r.pass === true ? '✓ pass' : r.pass === false ? '✕ fail' : '— not run'}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </details>
                  )}
                  {(jobDone || jobRejected) && (
                    <p className="ct-muted" data-kn="trainer-job-eval">
                      {jobDone
                        ? `Measured result: ${verdict?.verdict_summary ?? 'recorded'}.`
                        : 'Measured result: the evaluation gate rejected this run — nothing registered, the adapter artifact was deleted with the rejection cleanup.'}
                    </p>
                  )}
                  {jobDone && job.adapter_path && (
                    attachConfirm === job.job_id ? (
                      <div className="ct-row" data-kn="trainer-attach-confirm">
                        <span className="ct-muted">Load this learned adapter with its exact base model through the standard model lane. The app verifies both digests before serving.</span>
                        <button className="btn btn-danger btn-sm" data-kn="trainer-attach-yes" onClick={() => void attachLearnedAdapter(job.adapter_path!, job.base_artifact_path)} disabled={isBusy}>Load adapter</button>
                        <button className="btn btn-secondary btn-sm" data-kn="trainer-attach-no" onClick={() => setAttachConfirm(null)} disabled={isBusy}>Cancel</button>
                      </div>
                    ) : (
                      <div className="ct-row">
                        <button className="btn btn-secondary btn-sm" data-kn="trainer-attach" onClick={() => setAttachConfirm(job.job_id)} disabled={isBusy}>Attach adapter</button>
                      </div>
                    )
                  )}
                </li>
                );
              })}
            </ul>
          </section>
          <section className="kn-card" aria-label="Start a training run" data-kn="trainer-start-card">
            <h3>Start a training run</h3>
            <p className="ct-muted" data-kn="trainer-start-explainer">
              A run trains a small adapter over ONE built dataset, on this machine only. The dataset's
              declared base digest must match the model artifact you point at — checked live below.
              Nothing starts without your click.
            </p>
            {trainerLane && trainerLane.runtime.provisioned && (
              <>
                <label className="kn-stack">
                  <span className="ct-muted">Built dataset (ready)</span>
                  <select
                    className="kn-input"
                    data-kn="trainer-start-dataset"
                    value={runDraft.datasetId}
                    onChange={e => { setRunDraft(d => ({ ...d, datasetId: e.target.value })); setRunDraftFacts(null); setRunDraftFactsError(''); }}
                    disabled={isBusy}
                  >
                    <option value="">— pick a ready dataset —</option>
                    {(trainerLane.datasets ?? []).filter(d => d.status === 'ready').map(d => (
                      <option key={d.dataset_id} value={d.dataset_id}>
                        {d.dataset_id} ({d.workspace}, base {d.base_sha256.slice(0, 12)}…, {d.row_count} rows)
                      </option>
                    ))}
                  </select>
                </label>
                {runDraft.datasetId && (() => {
                  const ds = (trainerLane.datasets ?? []).find(d => d.dataset_id === runDraft.datasetId);
                  return ds ? (
                    <p className="ct-muted" data-kn="trainer-start-workspace">
                      Runs in the <strong>{ds.workspace}</strong> workspace — the dataset belongs there, and company material never mixes into a personal training set.
                    </p>
                  ) : null;
                })()}
                <label className="kn-stack">
                  <span className="ct-muted">Model artifact (.gguf) the dataset's base digest must match</span>
                  <input
                    className="kn-input"
                    value={runDraft.artifactPath}
                    onChange={e => { setRunDraft(d => ({ ...d, artifactPath: e.target.value })); setRunDraftFacts(null); setRunDraftFactsError(''); }}
                    data-kn="trainer-start-artifact"
                    disabled={isBusy}
                  />
                </label>
                {busy === 'Check model artifact' && (
                  <p className="ct-muted" role="status" data-kn="trainer-run-progress">
                    Checking trainer/base structural compatibility, then the full model-file digest. Large GGUF files can take a few minutes.
                  </p>
                )}
                {busy === 'Start training run' && (
                  <p className="ct-muted" role="status" data-kn="trainer-run-progress">
                    Checking trainer/base structural compatibility first. Structurally compatible models then require full verification of every pinned trainer file and the complete model digest before training starts; large files can take several minutes.
                  </p>
                )}
                {runDraftFactsError && <div className="ct-alert" role="alert" data-kn="trainer-artifact-error">Training artifact check failed: {runDraftFactsError}</div>}
                {runDraftFacts && (() => {
                  const ds = (trainerLane.datasets ?? []).find(d => d.dataset_id === runDraft.datasetId);
                  const matches = ds && runDraftFacts.base_sha256 === ds.base_sha256;
                  return (
                    <p className="ct-muted" data-kn="trainer-artifact-check">
                      {ds
                        ? (matches
                          ? `Digest matches this dataset's declared base (${runDraftFacts.base_sha256.slice(0, 12)}…).`
                          : `Digest DOES NOT match this dataset's declared base (${ds.base_sha256.slice(0, 12)}…) — the run would refuse.`)
                        : `Artifact read: base ${runDraftFacts.base_sha256.slice(0, 12)}… — pick a dataset to compare.`}
                    </p>
                  );
                })()}
                <div className="ct-row">
                  <button className="btn btn-secondary btn-sm" data-kn="trainer-start-check" onClick={() => void checkRunArtifact()} disabled={isBusy}>Check model digest</button>
                  {startConfirm && runDraft.datasetId && runDraft.artifactPath.trim() ? (
                    <>
                      <span className="ct-muted" data-kn="trainer-start-confirm-text">
                        Start the run? It trains ONLY rows you approved in {runDraft.datasetId} and stops if the evaluation says no.
                      </span>
                      <button className="btn btn-danger btn-sm" data-kn="trainer-start-yes" onClick={() => void startTrainingRun()} disabled={isBusy}>{busy === 'Start training run' ? 'Verifying…' : 'Start the run'}</button>
                      <button className="btn btn-secondary btn-sm" data-kn="trainer-start-no" onClick={() => setStartConfirm(false)} disabled={isBusy}>Cancel</button>
                    </>
                  ) : (
                    <button className="btn btn-secondary btn-sm" data-kn="trainer-start" onClick={() => setStartConfirm(true)} disabled={isBusy}>Start a training run…</button>
                  )}
                </div>
              </>
            )}
            {trainerLane && !trainerLane.runtime.provisioned && (
              <p className="ct-muted" data-kn="trainer-start-unavailable">
                Runs cannot start until the trainer runtime is staged and verified on this machine.
              </p>
            )}
          </section>
        </>
      )}
    </section>
  );

  const openTraining = () => {
    setTab('training');
    const section = advancedToolsRef.current;
    if (section) {
      section.open = true;
      section.scrollIntoView?.({ behavior: 'smooth', block: 'start' });
    }
  };

  const openAdvancedTools = () => {
    setTab('explorer');
    const section = advancedToolsRef.current;
    if (section) {
      section.open = true;
      section.scrollIntoView?.({ behavior: 'smooth', block: 'start' });
    }
  };

  const openSkillsWorkspace = () => {
    setLibraryQuery('');
    setReviewOnly(false);
    focusSkillsAfterNavigation.current = true;
    if (advancedToolsRef.current) advancedToolsRef.current.open = true;
    setTab('sources');
  };

  const visibleProcedures = filteredProcedures.filter(item => !reviewOnly || item.status === SKILL_STATUS_PROPOSED);
  const visibleCatalog = filteredImportedSkills.filter(item => !reviewOnly || item.status === 'candidate');
  const pendingReviews = filteredProcedures.filter(item => item.status === SKILL_STATUS_PROPOSED).length
    + filteredImportedSkills.filter(item => item.status === 'candidate').length;
  const jumpToSkillSection = (name: string) => {
    const section = skillsAccordionRef.current?.querySelector<HTMLElement>(`[data-kn="${name}"]`);
    section?.focus({ preventScroll: true });
    section?.scrollIntoView?.({ block: 'start' });
  };

  const learnPanel = (
    <section id="kn-panel-learn" role="tabpanel" aria-labelledby="kn-tab-learn"
      className="kn-panel" data-kn="learn-panel">
      <LocalReference />
      <LearnCenter records={status?.catalog_entries ?? 0} onOpenAdvanced={openAdvancedTools} onOpenSkills={openSkillsWorkspace} onOpenTraining={openTraining} />
      <ComputePreview />
    </section>
  );
  const sourcesPanel = (
    <section
      id="kn-panel-sources"
      role="tabpanel"
      aria-labelledby="kn-tab-sources"
      className="kn-panel"
      data-kn="sources-panel"
    >
      {renderLibrarySearch(
        normalizedLibraryQuery
          ? `Showing ${sourceSearchMatchCount} matches across ${sourceSearchMatchGroups} lists (${sourceSearchLoadedCount} loaded).`
          : `${sourceSearchLoadedCount} entries are available in the loaded lists.`,
        'Searches source names and paths, staged material, corrections, procedures, installed skills, datasets, adapters, and preferences. Search stays on this device; it does not scan folders or change data.',
      )}
      <ConnectFolderDrop />
      <p className="ct-muted" data-kn="sources-explainer">
        Registered sources identify folders, but do not scan or index them.
        Content must be explicitly distilled or staged, then reviewed. Reads
        still pass the live granted-folder gate. Allowing a source for training
        only permits dataset preparation; a separate consented run, compatible
        base model, provisioned trainer, and hardware admission are required.
      </p>
      {learnSourcesError && <div className="ct-alert" role="alert">{learnSourcesError}</div>}
      <details className="kn-accordion" data-kn="accordion-sources" hidden={Boolean(normalizedLibraryQuery) && filteredSources.length === 0} open={normalizedLibraryQuery ? filteredSources.length > 0 : undefined}>
        <summary><span>Folders and sources</span><span className="ct-muted">{learnSources?.length ?? '…'} registered</span></summary>
      <div className="kn-card" data-kn="source-add">
        <h3>Add or update a source</h3>
        <label className="kn-stack">
          <span className="ct-muted">Id (short lowercase slug, letters/digits/-/_; reused id updates that source)</span>
          <input
            className="kn-input"
            value={sourceDraftId}
            onChange={e => { setSourceDraftId(e.target.value); }}
            data-kn="source-id-input"
            aria-label="Source id"
          />
        </label>
        <label className="kn-stack">
          <span className="ct-muted">Label (1–128 characters)</span>
          <input
            className="kn-input"
            value={sourceDraftLabel}
            onChange={e => { setSourceDraftLabel(e.target.value); }}
            data-kn="source-label-input"
            aria-label="Source label"
          />
        </label>
        <label className="kn-stack">
          <span className="ct-muted">Granted folder</span>
          {grantedRoots && grantedRoots.length > 0 && (
            <select
              className="kn-input"
              value=""
              onChange={e => { if (e.target.value) setSourceDraftRoot(e.target.value); }}
              data-kn="source-root-select"
              aria-label="Pick a granted folder"
            >
              <option value="">— pick a granted folder —</option>
              {grantedRoots.map(root => (
                <option key={root} value={root}>{root}</option>
              ))}
            </select>
          )}
          <input
            className="kn-input"
            value={sourceDraftRoot}
            onChange={e => { setSourceDraftRoot(e.target.value); }}
            data-kn="source-root-input"
            aria-label="Granted folder path"
          />
        </label>
        <label className="kn-stack">
          <span className="ct-muted">Workspace scope</span>
          <select
            className="kn-input"
            value={sourceDraftWorkspace}
            onChange={e => { setSourceDraftWorkspace(e.target.value); }}
            data-kn="source-workspace-select"
            aria-label="Workspace scope"
          >
            {WORKSPACE_OPTIONS.map(option => (
              <option key={option.value} value={option.value}>{option.label}</option>
            ))}
          </select>
        </label>
        {learnSourceProblems.length > 0 && (
          <ul className="ct-muted" data-kn="source-problems">
            {learnSourceProblems.map(problem => <li key={problem}>{problem}</li>)}
          </ul>
        )}
        <div className="ct-row">
          <button
            className="btn btn-primary"
            data-kn="source-save"
            onClick={() => void saveLearnSource()}
            disabled={isBusy || learnSourceProblems.length > 0}
          >
            Save source
          </button>
          {grantsLoaded.current && <span className="ct-muted">Grants list: what the app may read right now.</span>}
        </div>
      </div>
      {learnSources === null && <p className="ct-muted" data-kn="sources-loading">Reading your sources…</p>}
      {learnSources !== null && (
        <div className="kn-card" data-kn="source-list">
          <h3>Registered sources</h3>
          {learnSources.length === 0 && (
            <p className="ct-muted" data-kn="sources-empty">
              No folder sources registered yet. Other learning inputs, such as approved corrections and verified skills, have their own review flows.
            </p>
          )}
          {learnSources.length > 0 && filteredSources.length === 0 && normalizedLibraryQuery && <p className="ct-muted" data-kn="source-no-match">No folder sources match “{libraryQuery.trim()}”.</p>}
          <ul className="kn-list">
            {filteredSources.map(src => (
              <li key={src.source_id} className="kn-item" data-kn="source-row">
                <div className="kn-row">
                  <strong className="kn-title" data-kn="source-label">{src.label}</strong>
                  <Chip tone="neutral" kn="source-id">id {src.source_id}</Chip>
                  <Chip tone={src.workspace === 'company' ? 'warn' : 'neutral'} kn="source-workspace">
                    {src.workspace === 'company' ? 'workspace: company' : 'workspace: personal'}
                  </Chip>
                  <Chip tone={src.include_in_retrieval ? 'neutral' : 'warn'} kn="source-retrieval">
                    {src.include_in_retrieval ? 'retrieval source enabled' : 'retrieval source disabled'}
                  </Chip>
                  <Chip tone="neutral" kn="source-training">
                    {src.training_eligible ? 'training preparation allowed' : 'training preparation not allowed'}
                  </Chip>
                </div>
                <p className="ct-muted" data-kn="source-root">Folder: {src.root}</p>
                <div className="ct-row">
                  <button
                    className="btn btn-secondary btn-sm"
                    data-kn="source-toggle"
                    onClick={() => void toggleLearnSource(src)}
                    disabled={isBusy}
                    aria-label={`${src.include_in_retrieval ? 'Exclude' : 'Include'} source ${src.source_id} ${src.include_in_retrieval ? 'from' : 'in'} retrieval`}
                  >
                    {src.include_in_retrieval ? 'Exclude from retrieval' : 'Include in retrieval'}
                  </button>
                  <button
                    className="btn btn-danger btn-sm"
                    data-kn="source-remove"
                    onClick={() => setSourceRemoveConfirm(src.source_id)}
                    disabled={isBusy}
                    aria-label={`Remove source ${src.source_id}`}
                  >
                    Remove
                  </button>
                </div>
                {sourceRemoveConfirm === src.source_id && (
                  <div className="ct-row" data-kn="source-remove-confirm">
                    <span className="ct-muted">
                      Remove <code>{src.source_id}</code>? The record stays in the vault for audit (tombstoned).
                    </span>
                    <button
                      className="btn btn-danger btn-sm"
                      data-kn="source-remove-confirm-button"
                      onClick={() => void removeLearnSource(src.source_id)}
                      disabled={isBusy}
                    >
                      Confirm remove
                    </button>
                    <button
                      className="btn btn-ghost btn-sm"
                      onClick={() => setSourceRemoveConfirm(null)}
                      disabled={isBusy}
                    >
                      Keep it
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
      </details>
      <details className="kn-accordion" data-kn="accordion-inbox" hidden={Boolean(normalizedLibraryQuery) && filteredInboxItems.length === 0} open={normalizedLibraryQuery ? filteredInboxItems.length > 0 : undefined}>
        <summary><span>Learning inbox</span><span className="ct-muted">{inboxItems?.length ?? '…'} staged</span></summary>
      <div className="kn-card" data-kn="inbox-add">
        <h3>Stage material into the inbox</h3>
        <p className="ct-muted" data-kn="inbox-explainer">
          Pastes material from a registered source into the learning inbox.
          Items are STAGED only — nothing here reaches the assistant until a
          promotion step you approve. Exact duplicates are refused; near
          duplicates are flagged, never dropped.
        </p>
        {stagingSources.length === 0 && (
          <p className="ct-muted">Register and keep a source enabled for retrieval first.</p>
        )}
        {stagingSources.length > 0 && (
          <>
            <label className="kn-stack">
              <span className="ct-muted">Source</span>
              <select
                className="kn-input"
                value={inboxDraftSource}
                onChange={e => { setInboxDraftSource(e.target.value); }}
                data-kn="inbox-source-select"
                aria-label="Inbox source"
              >
                <option value="">— pick a registered source —</option>
                {stagingSources.map(src => (
                  <option key={src.source_id} value={src.source_id}>{src.label} ({src.source_id})</option>
                ))}
              </select>
            </label>
            <label className="kn-stack">
              <span className="ct-muted">Title (1–128 characters)</span>
              <input
                className="kn-input"
                value={inboxDraftLabel}
                onChange={e => { setInboxDraftLabel(e.target.value); }}
                data-kn="inbox-label-input"
                aria-label="Staged item title"
              />
            </label>
            <label className="kn-stack">
              <span className="ct-muted">Material</span>
              <textarea
                className="kn-input"
                rows={6}
                value={inboxDraftText}
                onChange={e => { setInboxDraftText(e.target.value); }}
                data-kn="inbox-text-input"
                aria-label="Staged material text"
              />
            </label>
            {inboxProblems.length > 0 && (
              <ul className="ct-muted" data-kn="inbox-problems">
                {inboxProblems.map(problem => <li key={problem}>{problem}</li>)}
              </ul>
            )}
            <div className="ct-row">
              <button
                className="btn btn-primary"
                data-kn="inbox-stage"
                onClick={() => void stageInboxItem()}
                disabled={isBusy || inboxProblems.length > 0}
              >
                Stage into inbox
              </button>
            </div>
          </>
        )}
      </div>
      {inboxItems === null && <p className="ct-muted" data-kn="inbox-loading">Reading the inbox…</p>}
      {inboxItems !== null && (
        <div className="kn-card" data-kn="inbox-list">
          <h3>Staged inbox</h3>
          {inboxItems.length === 0 && (
            <p className="ct-muted" data-kn="inbox-empty">Nothing staged yet. Staged material waits here; nothing is auto-promoted.</p>
          )}
          {inboxItems.length > 0 && filteredInboxItems.length === 0 && normalizedLibraryQuery && <p className="ct-muted" data-kn="inbox-no-match">No staged items match “{libraryQuery.trim()}”.</p>}
          <ul className="kn-list">
            {filteredInboxItems.map(item => (
              <li key={item.item_id} className="kn-item" data-kn="inbox-item">
                <div className="kn-row">
                  <strong className="kn-title" data-kn="inbox-label">{item.label}</strong>
                  <Chip tone="neutral" kn="inbox-source">source {item.source_id}</Chip>
                  <Chip tone="neutral" kn="inbox-revision">rev {item.revision}</Chip>
                  {item.near_duplicate_of && (
                    <Chip tone="warn" kn="inbox-dup">
                      near-duplicate of {item.near_duplicate_of} ({item.near_duplicate_cosine?.toFixed(2)})
                    </Chip>
                  )}
                </div>
                <p className="ct-muted" data-kn="inbox-preview">{inboxPreview(item.text)}</p>
                <p className="ct-muted" data-kn="inbox-captured">
                  Captured {item.captured_at} · {item.byte_len} bytes · {item.dupe_scan}
                </p>
                <div className="ct-row">
                  <button
                    className="btn btn-danger btn-sm"
                    data-kn="inbox-remove"
                    onClick={() => setInboxRemoveConfirm(item.item_id)}
                    disabled={isBusy}
                    aria-label={`Remove staged item ${item.item_id}`}
                  >
                    Remove
                  </button>
                </div>
                {inboxRemoveConfirm === item.item_id && (
                  <div className="ct-row" data-kn="inbox-remove-confirm">
                    <span className="ct-muted">
                      Remove <code>{item.item_id}</code>? The record stays in the vault for audit (tombstoned).
                    </span>
                    <button
                      className="btn btn-danger btn-sm"
                      data-kn="inbox-remove-confirm-button"
                      onClick={() => void removeInboxItem(item.item_id)}
                      disabled={isBusy}
                    >
                      Confirm remove
                    </button>
                    <button
                      className="btn btn-ghost btn-sm"
                      onClick={() => setInboxRemoveConfirm(null)}
                      disabled={isBusy}
                    >
                      Keep it
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
      </details>
      <details className="kn-accordion" data-kn="accordion-corrections" hidden={Boolean(normalizedLibraryQuery) && filteredCorrections.length === 0} open={normalizedLibraryQuery ? filteredCorrections.length > 0 : undefined}>
        <summary><span>Corrections</span><span className="ct-muted">{corrections?.length ?? '…'} saved</span></summary>
      <div className="kn-card" data-kn="corr-add">
        <h3>Capture a correction</h3>
        <p className="ct-muted" data-kn="corr-explainer">
          Teach UnoOne from what you correct: capture what it said against what
          it should say, labelled factual, preference or workflow. The SAME pair
          captured again builds confidence — it never creates a silent
          duplicate. A correction becomes a learning example ONLY when you
          approve it; nothing is automatic.
        </p>
        <label className="kn-stack">
          <span className="ct-muted">What it said originally</span>
          <textarea
            className="kn-input"
            rows={3}
            value={corrDraftOriginal}
            onChange={e => { setCorrDraftOriginal(e.target.value); }}
            data-kn="corr-original-input"
            aria-label="Original text"
          />
        </label>
        <label className="kn-stack">
          <span className="ct-muted">What it should say</span>
          <textarea
            className="kn-input"
            rows={3}
            value={corrDraftCorrected}
            onChange={e => { setCorrDraftCorrected(e.target.value); }}
            data-kn="corr-corrected-input"
            aria-label="Corrected text"
          />
        </label>
        <label className="kn-stack">
          <span className="ct-muted">Type</span>
          <select
            className="kn-input"
            value={corrDraftType}
            onChange={e => { setCorrDraftType(e.target.value as CorrectionType); }}
            data-kn="corr-type-select"
            aria-label="Correction type"
          >
            {CORRECTION_TYPES.map(type => (
              <option key={type} value={type}>{type}</option>
            ))}
          </select>
        </label>
        {corrProblems.length > 0 && (
          <ul className="ct-muted" data-kn="corr-problems">
            {corrProblems.map(problem => <li key={problem}>{problem}</li>)}
          </ul>
        )}
        <div className="ct-row">
          <button
            className="btn btn-primary"
            data-kn="corr-capture"
            onClick={() => void captureCorrection()}
            disabled={isBusy || corrProblems.length > 0}
          >
            Capture correction
          </button>
        </div>
      </div>
      {corrections === null && <p className="ct-muted" data-kn="corr-loading">Reading corrections…</p>}
      {corrections !== null && (
        <div className="kn-card" data-kn="corr-list">
          <h3>Captured corrections</h3>
          {corrections.length === 0 && (
            <p className="ct-muted" data-kn="corr-empty">
              Nothing captured yet. Corrections are facts about what you prefer — review and approve each one.
            </p>
          )}
          {corrections.length > 0 && filteredCorrections.length === 0 && normalizedLibraryQuery && <p className="ct-muted" data-kn="correction-no-match">No corrections match “{libraryQuery.trim()}”.</p>}
          <ul className="kn-list">
            {filteredCorrections.map(item => (
              <li key={item.correction_id} className="kn-item" data-kn="corr-item">
                <div className="kn-row">
                  <strong className="kn-title" data-kn="corr-type">{item.declared_type}</strong>
                  <Chip tone="neutral" kn="corr-repeat">
                    {item.repeat_count === 1 ? 'seen once' : `seen ${item.repeat_count}×`}
                  </Chip>
                  <Chip tone={item.status === 'approved_example' ? 'neutral' : 'warn'} kn="corr-status">
                    {item.status === 'approved_example' ? 'approved example' : 'captured (not approved)'}
                  </Chip>
                </div>
                <p className="ct-muted" data-kn="corr-pair">
                  {inboxPreview(item.original_text, 100)} → {inboxPreview(item.corrected_text, 100)}
                </p>
                <p className="ct-muted" data-kn="corr-captured">Captured {item.captured_at}</p>
                <div className="ct-row">
                  {item.status !== 'approved_example' && (
                    <button
                      className="btn btn-secondary btn-sm"
                      data-kn="corr-approve"
                      onClick={() => void approveCorrection(item.correction_id)}
                      disabled={isBusy}
                      aria-label={`Approve correction ${item.correction_id} as a learning example`}
                    >
                      Approve as learning example
                    </button>
                  )}
                  {item.status === CORRECTION_STATUS_APPROVED && item.declared_type === 'preference' && (
                    <button
                      className="btn btn-secondary btn-sm"
                      data-kn="corr-preference"
                      onClick={() => void promoteCorrectionToPreference(item.correction_id, item.corrected_text)}
                      disabled={isBusy}
                      aria-label={`Use correction ${item.correction_id} as my preference`}
                    >
                      Use as my preference
                    </button>
                  )}
                  {item.status === CORRECTION_STATUS_APPROVED && item.declared_type === CORRECTION_TYPE_WORKFLOW && (
                    <button
                      className="btn btn-secondary btn-sm"
                      data-kn="corr-workflow"
                      onClick={() => void promoteCorrectionToSkill(item.correction_id, item.original_text, item.corrected_text)}
                      disabled={isBusy}
                      aria-label={`Use correction ${item.correction_id} as a procedure proposal`}
                    >
                      Turn into procedure
                    </button>
                  )}
                  <button
                    className="btn btn-danger btn-sm"
                    data-kn="corr-remove"
                    onClick={() => setCorrRemoveConfirm(item.correction_id)}
                    disabled={isBusy}
                    aria-label={`Remove correction ${item.correction_id}`}
                  >
                    Remove
                  </button>
                </div>
                {corrRemoveConfirm === item.correction_id && (
                  <div className="ct-row" data-kn="corr-remove-confirm">
                    <span className="ct-muted">
                      Remove <code>{item.correction_id}</code>? The record stays in the vault for audit (tombstoned).
                    </span>
                    <button
                      className="btn btn-danger btn-sm"
                      data-kn="corr-remove-confirm-button"
                      onClick={() => void removeCorrection(item.correction_id)}
                      disabled={isBusy}
                    >
                      Confirm remove
                    </button>
                    <button
                      className="btn btn-ghost btn-sm"
                      onClick={() => setCorrRemoveConfirm(null)}
                      disabled={isBusy}
                    >
                      Keep it
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
      </details>
      <details ref={skillsAccordionRef} className="kn-accordion" data-kn="accordion-skills" hidden={Boolean(normalizedLibraryQuery) && filteredProcedures.length + filteredImportedSkills.length === 0} open={normalizedLibraryQuery ? filteredProcedures.length + filteredImportedSkills.length > 0 : undefined}>
        <summary><span>Skills and procedures</span><span className="ct-muted">
          {procedureFailure || catalogFailure ? 'Some lists unavailable · retry' : !skills || !importedSkills ? 'Loading…' : `${skills.length + importedSkills.length} entries · ${pendingReviews} to review`}
        </span></summary>
      <div className="kn-card" data-kn="skill-add" ref={skillEditorRef}>
        <h3>My procedures</h3>
        <p>Write your own steps, find patterns in recent work or review guidance for future requests.</p>
        <div className="ct-row">
          <button className="btn btn-secondary" onClick={() => jumpToSkillSection('skill-list')} disabled={!skills}>Saved procedures ({visibleProcedures.length})</button>
          <button className="btn btn-secondary" data-kn="skill-jump-history" onClick={() => jumpToSkillSection('skill-history')}>Find repeated work</button>
          <button className="btn btn-secondary" onClick={() => jumpToSkillSection('skill-catalog')}>Guidance ({visibleCatalog.length})</button>
          <button className="btn btn-secondary" aria-pressed={reviewOnly} data-kn="skill-review-filter" onClick={() => setReviewOnly(!reviewOnly)}>
            {reviewOnly ? 'Show all skills' : `Needs review (${pendingReviews})`}
          </button>
          <button className="btn btn-ghost" disabled={isBusy} onClick={() => { void loadSkills(); void loadImportedSkills(); }}>Refresh skills</button>
        </div>
        {reviewOnly && <p role="status">Showing only proposals and guidance awaiting review. {pendingReviews} remaining.</p>}
        {normalizedLibraryQuery && <button className="btn btn-ghost" onClick={() => setLibraryQuery('')}>Clear library search: {normalizedLibraryQuery}</button>}
        <details className="kn-skill-review" data-kn="skill-local-guide">
          <summary>Find or combine personal procedures in local Chat</summary>
          <p>In Local Chat, try <code>My defaults: units</code> or <code>My units: cm or feet</code>. These read reviewed reply defaults without asking a model. Ordinary notes never decide a unit.</p>
          <p>Try <code>Find skill: prepare a travel pass</code>. Matching titles are suggestions only. If local semantic search is unavailable, use the exact title.</p>
          <p>To read several fields without giving the model tools, create a procedure named Travel pass with steps <code>Return the value of field route.</code> and another named Ticket number with <code>Return the value of field code.</code> Test each yourself before verifying it.</p>
          <p>In Local Chat, enter <code>Run skills: Travel pass + Ticket number | route=East; code=003</code>. You should see East and 003. Use up to four distinct verified titles, each with a supported field rule. If any step is missing or ambiguous, nothing is returned. This command never sends, changes or submits anything.</p>
          {labControls && <p><strong>Export counts with two approvals.</strong> In Local Chat with agent tools on, try <code>Export skills: Mailbox + Week | labels + events -&gt; report.txt</code>. First verify procedures named Mailbox and Week with steps <code>Return the value of field labels.</code> and <code>Return the value of field events.</code> respectively. Choose one to three distinct fields in order: labels (Gmail), calendars or events (primary calendar, next seven days). The app reads Google data locally to count results. Review those reads, then separately approve the exact text file and readback in an existing workspace. The write can replace an existing file. Incomplete pages stop the export.</p>}
        </details>
        <SkillImport busy={isBusy} skills={skills} save={saveImportedDraft} />
        <h4>{skillEditingId ? 'Edit a proposal' : 'Write a procedure'}</h4>
        <p className="ct-muted" data-kn="skill-explainer">
          A saved procedure starts as a proposal. It is verified only by YOUR
          attestation: try each step, then confirm it worked as written. No model labels anything
          verified. Your confirmation and the format checks are recorded together.
        </p>
        {skillEditingId && (
          <p className="ct-muted" data-kn="skill-edit-note">
            Revising an unverified proposal creates a new content-bound draft and retires the old one. Any change requires a fresh attestation.
          </p>
        )}
        {editingSource && <details className="kn-skill-review" data-kn="skill-original">
          <summary>Compare with saved version · {editingSource.updated_at}</summary>
          <pre>{editingSource.title}{'\n'}{editingSource.steps}</pre>
        </details>}
        {staleRevision && <p role="alert">The saved proposal changed or is unavailable. Copy your edits before cancelling and reopening the latest version.</p>}
        <label className="kn-stack">
          <span className="ct-muted">Title</span>
          <input
            className="kn-input"
            disabled={isBusy}
            placeholder="For example, Prepare the weekly recap"
            value={skillDraftTitle}
            onChange={e => { setSkillDraftTitle(e.target.value); }}
            data-kn="skill-title"
            aria-label="Procedure title"
          />
        </label>
        <label className="kn-stack">
          <span className="ct-muted">Steps</span>
          <textarea
            className="kn-input"
            rows={5}
            disabled={isBusy}
            placeholder="Start with the first action. Add one step per line and explain how to check the result."
            value={skillDraftSteps}
            onChange={e => { setSkillDraftSteps(e.target.value); }}
            data-kn="skill-steps"
            aria-label="Procedure steps"
          />
        </label>
        {skillProblemsList.length > 0 && (
          <ul className="ct-muted" data-kn="skill-problems">
            {skillProblemsList.map(problem => <li key={problem}>{problem}</li>)}
          </ul>
        )}
        <div className="ct-row">
          <button
            className="btn btn-primary"
            data-kn="skill-save"
            onClick={() => void saveSkill()}
            disabled={isBusy || Boolean(staleRevision) || skillProblemsList.length > 0}
          >
            {skillEditingId ? 'Save revised proposal' : 'Save as proposal'}
          </button>
          {editorOccupied && (
            <button
              className="btn btn-ghost"
              data-kn="skill-edit-cancel"
              onClick={cancelSkillRevision}
              disabled={isBusy}
            >{skillEditingId ? 'Cancel revision' : 'Clear editor'}</button>
          )}
        </div>
        {editorOccupied && <p className="ct-muted">Save or clear the editor before starting another edit.</p>}
        {error && /procedure/i.test(error) && <p role="alert">{error} Refresh skills to check the latest version.</p>}
        {notice && /procedure|proposal/i.test(notice) && <p role="status">{notice}</p>}
      </div>
      {procedureFailure ? <p role="alert" data-kn="skill-load-error">{procedureFailure} <button className="btn btn-secondary" onClick={() => void loadSkills()}>Retry procedures</button></p> : skills === null && <p className="ct-muted" data-kn="skill-loading">Reading procedures…</p>}
      {skills !== null && (
        <div className="kn-card" data-kn="skill-list" tabIndex={-1}>
          <h3>Saved procedures</h3>
          {reviewOnly && !visibleProcedures.length && skills.length > 0 && <p>No proposals awaiting review in these results.</p>}
          {skills.length === 0 && (
            <p className="ct-muted" data-kn="skill-empty">
              Nothing captured yet. Write a title and its steps above and save it as a proposal.
            </p>
          )}
          {skills.length > 0 && filteredProcedures.length === 0 && normalizedLibraryQuery && <p className="ct-muted" data-kn="procedure-no-match">No user procedures match “{libraryQuery.trim()}”.</p>}
          <ul className="kn-list">
            {visibleProcedures.map(item => (
              <li key={`${item.skill_id}:${item.updated_at}`} className="kn-item" data-kn="skill-item">
                <p className="ct-muted" data-kn="skill-title">{
                  inboxPreview(item.title, 100)
                }{' '}
                  <span className="ct-muted">{
                    item.status === SKILL_STATUS_VERIFIED
                      ? `verified ${item.receipt?.verified_at ?? ''}`
                      : item.status
                  }</span>
                </p>
                <p className="ct-muted" data-kn="skill-steps">{inboxPreview(item.steps, 140)}</p>
                {!item.updated_at && <p role="alert">Missing version. Refresh skills before making changes.</p>}
                <p data-kn="skill-revision">{item.workspace} · Updated {item.updated_at} · {item.status === SKILL_STATUS_VERIFIED ? 'Verified by you, not tested by a model' : 'Not yet verified'}</p>
                <details className="kn-skill-review">
                  <summary>Read all steps and review record</summary>
                  <pre>{item.title}{'\n'}{item.steps}</pre>
                  <p>Created {item.created_at} · Record <code>{item.skill_id}</code></p>
                  {item.receipt && <div data-kn="skill-receipt">
                    <p>{item.receipt.attestation}</p>
                    <p>Checks: {item.receipt.checks.join(', ')}</p>
                    <p>Verified content fingerprint (SHA-256): <code>{item.receipt.content_sha256}</code></p>
                  </div>}
                </details>
                {item.origin_correction_id && (
                  <p className="ct-muted" data-kn="skill-origin">
                    from approved correction {item.origin_correction_id}
                  </p>
                )}
                <div className="ct-row">
                  {item.status === SKILL_STATUS_PROPOSED && (
                    <>
                      <button
                        className="btn btn-secondary btn-sm"
                        data-kn="skill-revise"
                        onClick={() => beginSkillRevision(item)}
                        disabled={isBusy || editorOccupied || !item.updated_at}
                        aria-label={`Revise proposal ${item.skill_id}`}
                      >Revise draft</button>
                      <button
                        className="btn btn-secondary btn-sm"
                        data-kn="skill-verify"
                        onClick={() => { setSkillRemoveConfirm(null); setSkillVerifyConfirm(item); }}
                        disabled={isBusy || !item.updated_at || skillEditingId === item.skill_id}
                        aria-label={`Attest procedure ${item.skill_id} as verified`}
                      >
                        I performed these steps
                      </button>
                    </>
                  )}
                  <button
                    className="btn btn-danger btn-sm"
                    data-kn="skill-remove"
                    onClick={() => { setSkillVerifyConfirm(null); setSkillRemoveConfirm(item); }}
                    disabled={isBusy || !item.updated_at}
                    aria-label={`Remove procedure ${item.skill_id}`}
                  >
                    Remove
                  </button>
                </div>
                <SkillExport item={item} />
                {skillVerifyConfirm === item && (
                  <div className="kn-skill-review" data-kn="skill-verify-confirm">
                    <strong>Check the exact steps before confirming</strong>
                    <pre>{item.title}{'\n'}{item.steps}</pre>
                    <span className="ct-muted">
                      I performed these steps and they worked as written. Verifying records
                      your attestation plus the structural checks in the receipt. Nothing
                      else makes a procedure verified.
                    </span>
                    <button
                      className="btn btn-primary btn-sm"
                      data-kn="skill-verify-confirm-button"
                      onClick={() => void verifySkill(item)}
                      disabled={isBusy}
                    >
                      Verify it
                    </button>
                    <button
                      className="btn btn-ghost btn-sm"
                      onClick={() => setSkillVerifyConfirm(null)}
                      disabled={isBusy}
                    >
                      Not yet
                    </button>
                  </div>
                )}
                {skillRemoveConfirm === item && (
                  <div className="ct-row" data-kn="skill-remove-confirm">
                    <span className="ct-muted">
                      Remove this procedure? The record stays in the vault for audit (tombstoned). {skillEditingId === item.skill_id && 'This also discards your unsaved edits.'}
                    </span>
                    <button
                      className="btn btn-danger btn-sm"
                      data-kn="skill-remove-confirm-button"
                      onClick={() => void removeSkill(item)}
                      disabled={isBusy}
                    >
                      Confirm remove
                    </button>
                    <button
                      className="btn btn-ghost btn-sm"
                      onClick={() => setSkillRemoveConfirm(null)}
                      disabled={isBusy}
                    >
                      Keep it
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
      <div className="kn-card" data-kn="skill-history" tabIndex={-1}>
        <p className="ct-muted" data-kn="autoskill-status">
          <strong>Learn a reusable procedure from repeated work</strong><br />
          AutoSkill can look for a task you repeated with the same tools across at least three different completed requests.
          It saves suggestions as drafts, not active instructions. A completed run does not prove success. Eligible runs have 2–24 confirmed tool results and a host-checked browser or desktop goal, or a reviewed literal write or count export with separate file readback. Six distinct examples may suggest an improved version.
          This does not train the model.<br />
          One review checks up to 256 recent encrypted project-run records. Suggestions keep only permitted task and action categories and tool IDs.
          They exclude paths, URLs, names, account details, raw request text, arguments, page text, outputs, and model identity.
        </p>
        <label className="kn-stack" data-kn="autoskill-consent-label">
          <span className="ct-row">
            <input
              type="checkbox"
              disabled={isBusy}
              checked={autoSkillConsent}
              onChange={event => setAutoSkillConsent(event.target.checked)}
              data-kn="autoskill-consent"
            />
            <span>Allow one review of recent project-run history to suggest skill drafts. No private document contents are read.</span>
          </span>
        </label>
        <button
          className="btn btn-secondary"
          onClick={() => void autoBuildSkills()}
          disabled={isBusy || !autoSkillConsent}
          data-kn="autoskill-build"
        >{busy === 'Build AutoSkill drafts' ? 'Reviewing recent work…' : 'Review runs and suggest skills'}</button>
        {notice.startsWith('AutoSkill scanned') && <p role="status">{notice} {reviewOnly && 'Review candidates in Guidance below.'}</p>}
        {error.startsWith('Could not build AutoSkill') && <p role="alert">{error} Allow a new review to retry.</p>}
      </div>
      <div className="kn-card" data-kn="skill-catalog" tabIndex={-1}>
        <h3>UNOONE skills and procedures</h3>
        {error && /enable skill guidance|remove imported skill/.test(error) && <p role="alert">{error} Check the latest version below before retrying.</p>}
        {notice && /Skill guidance enabled|Imported skill removed/.test(notice) && <p role="status">{notice}</p>}
        <p className="ct-muted" data-kn="skill-catalog-explainer">
          Install UNOONE's curated, model-neutral skill guidance in the encrypted vault. Existing entries remain reviewable and removable. Every run checks the tools actually available in that turn; skill text cannot grant permissions or execute scripts. External skill uploads are not available in this beta.
        </p>
        <div className="ct-row" data-kn="builtin-skill-install-card">
          <button
            className="btn btn-primary"
            onClick={() => void installCoreSkills()}
            disabled={isBusy}
            aria-label="Install or update UNOONE core skills"
            aria-busy={installingCoreSkills}
            data-kn="builtin-skill-install"
          >
            {installingCoreSkills ? (
              <><span className="kn-skill-install-spinner" aria-hidden="true" /> Installing core skills…</>
            ) : 'Install or update UNOONE core skills'}
          </button>
          <span className="ct-muted">One step · 24 curated workflows · managed by UNOONE releases · stored in the encrypted vault · removable any time</span>
        </div>
        {coreSkillsInstallFeedback && (
          <div
            className={`kn-skill-install-feedback ${coreSkillsInstallFeedback.kind}`}
            data-kn="core-skill-install-feedback"
            role={coreSkillsInstallFeedback.kind === 'error' ? 'alert' : 'status'}
            aria-live={coreSkillsInstallFeedback.kind === 'error' ? 'assertive' : 'polite'}
            aria-atomic="true"
          >
            <span className="kn-skill-install-mark" aria-hidden="true">
              {coreSkillsInstallFeedback.kind === 'success' ? '✓' : coreSkillsInstallFeedback.kind === 'error' ? '!' : ''}
            </span>
            <div className="kn-skill-install-copy">
              {coreSkillsInstallFeedback.kind === 'working' ? (
                <>
                  <strong>Installing core skills</strong>
                  <span>Saving the managed workflows to your encrypted vault…</span>
                  <span className="kn-skill-install-progress" aria-hidden="true"><span /></span>
                </>
              ) : coreSkillsInstallFeedback.kind === 'success' ? (
                <>
                  <strong>{coreSkillsInstallFeedback.enabled} currently enabled · {coreSkillsInstallFeedback.total} total</strong>
                  <span>{coreSkillsInstallFeedback.added} added or updated · {coreSkillsInstallFeedback.alreadyEnabled} already current</span>
                </>
              ) : (
                <>
                  <strong>Skills could not be installed</strong>
                  <span>{coreSkillsInstallFeedback.message}</span>
                </>
              )}
            </div>
          </div>
        )}
        <p className="ct-muted" data-kn="builtin-skill-scope">
          The core set covers files, knowledge and memory, research, documents, writing, connected email/calendar reading, browser and desktop control, forms, coding, testing, task continuity, and skill authoring. These are model-neutral procedures, not extra tools. A skill stays dormant when its required tool or connector is absent.
        </p>
        <p className="ct-muted" data-kn="skill-updates-note">
          Core skill updates ship with UNOONE releases. This action installs the current set and replaces older UNOONE-owned versions only after the new guidance is enabled. Arbitrary skill ZIP or script uploads are disabled for this beta.
        </p>
        {catalogFailure ? <p role="alert" data-kn="skill-catalog-error">{catalogFailure} <button className="btn btn-secondary" onClick={() => void loadImportedSkills()}>Retry guidance</button></p> : importedSkills === null ? (
          <p className="ct-muted" data-kn="skill-catalog-loading">Reading installed skill guidance…</p>
        ) : (
          <div data-kn="skill-catalog-list">
            <h4>Guidance · {visibleCatalog.length} shown of {importedSkills.length}</h4>
            {reviewOnly && !visibleCatalog.length && importedSkills.length > 0 && <p>No guidance awaiting review in these results.</p>}
            {importedSkills.length === 0 ? (
              <p className="ct-muted" data-kn="skill-catalog-empty">No skill guidance installed yet.</p>
            ) : (
              <ul className="kn-list">
                {visibleCatalog.map(item => (
                  <li key={item.skill_key} className="kn-item" data-kn="imported-skill-item">
                    <p data-kn="imported-skill-title">
                      <strong>{item.name}</strong> <span className="ct-muted">· {item.origin === 'unoone_builtin' || item.origin === 'curated_builtin' ? 'UNOONE core' : item.origin === 'auto_skill' ? 'AutoSkill' : 'imported'} · v{item.version} · {item.status}</span>
                    </p>
                    {!item.updated_at && <p role="alert">Missing version. Refresh skills before making changes.</p>}
                    <p data-kn="catalog-revision">{item.status === 'candidate' ? 'Needs review · not enabled' : item.status === 'approved_guidance' ? 'Enabled guidance' : item.status} · Updated {item.updated_at}</p>
                    <p className="ct-muted">{item.description}</p>
                    <p className="ct-muted">
                      Requested capabilities: {item.requested_capabilities.join(', ') || 'none declared'}.
                      UNOONE checks tool access again on every run.
                    </p>
                    {!!item.unavailable_capabilities?.length && (
                      <p className="ct-muted" data-kn="skill-unavailable-capabilities">
                        Unavailable in this build: {item.unavailable_capabilities.join(', ')}. This entry cannot be enabled until UNOONE has matching tools.
                      </p>
                    )}
                    {item.origin === 'auto_skill' && (
                      <p className="ct-muted" data-kn="autoskill-provenance">
                        AutoSkill · {item.source_run_count} distinct completed inputs · observed tools: {item.observed_tool_ids.join(' → ')}. Goal success was not independently proven. UNOONE can use enabled guidance only when every observed tool is available for the current run; approval does not create or enable tools.
                      </p>
                    )}
                    <details>
                      <summary>Read full workflow · fingerprint {item.content_sha256.slice(0, 16)}…</summary>
                      <p>Tool mapping: {item.capability_mapping || 'not declared'}</p>
                      <p>Content SHA-256: <code>{item.content_sha256}</code></p>
                      {item.approved_at && <p>Approved {item.approved_at} · Recorded fingerprint <code>{item.approval_sha256}</code></p>}
                      <pre className="ct-muted" style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>{item.content}</pre>
                    </details>
                    <div className="ct-row">
                      {item.origin === 'auto_skill' && (
                        <button
                          className="btn btn-secondary btn-sm"
                          onClick={() => beginAutoSkillProcedureDraft(item)}
                          disabled={isBusy || editorOccupied}
                          data-kn="autoskill-create-procedure"
                        >Create editable procedure draft</button>
                      )}
                      {item.status === 'candidate' && (
                        <button
                          className="btn btn-primary btn-sm"
                          onClick={() => { setCatalogRemoveConfirm(null); setCatalogApproval(item); }}
                          disabled={isBusy || !item.updated_at || Boolean(item.unavailable_capabilities?.length)}
                          data-kn="imported-skill-approve"
                        >Review to enable</button>
                      )}
                      <button
                        className="btn btn-danger btn-sm"
                        onClick={() => { setCatalogApproval(null); setCatalogRemoveConfirm(item); }}
                        disabled={isBusy || !item.updated_at}
                        data-kn="imported-skill-remove"
                      >Remove</button>
                    </div>
                    {catalogApproval === item && item.status === 'candidate' && (
                      <div className="kn-skill-review" data-kn="catalog-approval-review">
                        <strong>Enable {item.name} for matching requests?</strong>
                        <p>Check these instructions for unsafe actions or private details. Enabling guidance does not prove it works or grant access to tools.</p>
                        <pre>{item.content}</pre>
                        <button className="btn btn-primary" data-kn="catalog-approve-yes" disabled={isBusy || !item.updated_at || Boolean(item.unavailable_capabilities?.length)} onClick={() => void approveImportedSkill(item)}>Approve and enable guidance</button>
                        <button className="btn btn-ghost" data-kn="catalog-approve-no" disabled={isBusy} onClick={() => setCatalogApproval(null)}>Not now</button>
                      </div>
                    )}
                    {catalogRemoveConfirm === item && (
                      <div className="ct-row" data-kn="imported-skill-remove-confirm">
                        <span className="ct-muted">Remove {item.name} from the active catalog? It will no longer guide future requests.</span>
                        <button className="btn btn-danger btn-sm" onClick={() => void removeImportedSkill(item)} disabled={isBusy}>Confirm remove</button>
                        <button className="btn btn-ghost btn-sm" onClick={() => setCatalogRemoveConfirm(null)} disabled={isBusy}>Keep it</button>
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            )}
            {importedSkills.length > 0 && filteredImportedSkills.length === 0 && normalizedLibraryQuery && <p className="ct-muted" data-kn="imported-skill-no-match">No installed skills match “{libraryQuery.trim()}”.</p>}
          </div>
        )}

      </div>
      </details>
      <details className="kn-accordion" data-kn="accordion-model-data" hidden={Boolean(normalizedLibraryQuery) && filteredDatasets.length + filteredAdapters.length === 0} open={normalizedLibraryQuery ? filteredDatasets.length + filteredAdapters.length > 0 : undefined}>
        <summary><span>Models and training data</span><span className="ct-muted">{(datasets?.length ?? 0) + (adapters?.length ?? 0)} records</span></summary>
      <div className="kn-card" data-kn="model-facts">
        <h3>Model eligibility</h3>
        <p className="ct-muted" data-kn="model-facts-explainer">
          Read what a model artifact on this machine actually declares: its
          digest, architecture, quantization and tokenizer facts, read LIVE
          from the file at every click. Compatibility is decided by the base
          DIGEST, never by a name, and any fact the artifact does not declare
          stays <strong>not declared</strong> — never guessed. Reading trains
          nothing, and this registry is filled only when a consent-gated
          training run actually produces an adapter (the Training tab runs
          it — it stays inert until you grant consent and start a run).
        </p>
        <label className="kn-stack">
          <span className="ct-muted">Model artifact path (GGUF)</span>
          <input
            className="kn-input"
            value={modelFactsPath}
            onChange={e => { setModelFactsPath(e.target.value); }}
            data-kn="model-facts-path"
            aria-label="Model artifact path"
            placeholder="e.g. C:\path\to\model.gguf"
          />
        </label>
        {modelFactsError && (
          <p className="ct-muted" data-kn="model-facts-error">{modelFactsError}</p>
        )}
        <div className="ct-row">
          <button
            className="btn btn-primary"
            data-kn="model-facts-read"
            onClick={() => void readModelFacts()}
            disabled={isBusy}
          >
            Read facts live
          </button>
        </div>
        {modelFacts && (
          <div data-kn="model-facts-body">
            <ul className="kn-list">
              <li className="kn-item" data-kn="model-fact-base-digest">
                <p className="ct-muted"><strong>Base digest</strong> {modelFacts.base_sha256.slice(0, 12)}…</p>
              </li>
              <li className="kn-item" data-kn="model-fact-arch">
                <p className="ct-muted"><strong>Architecture</strong> {modelFacts.architecture ?? 'not declared'}</p>
              </li>
              <li className="kn-item" data-kn="model-fact-quant">
                <p className="ct-muted"><strong>Quantization</strong> {modelFacts.quant_label}</p>
              </li>
              <li className="kn-item" data-kn="model-fact-tokenizer">
                <p className="ct-muted"><strong>Tokenizer</strong> {modelFacts.tokenizer_ggml_model ?? 'not declared'}</p>
              </li>
              <li className="kn-item" data-kn="model-fact-vocab">
                <p className="ct-muted"><strong>Vocabulary</strong> {modelFacts.tokens_count === null ? 'not declared' : modelFacts.tokens_count}</p>
              </li>
              <li className="kn-item" data-kn="model-fact-context">
                <p className="ct-muted"><strong>Native context</strong> {modelFacts.native_context ?? 'not declared'}</p>
              </li>
              <li className="kn-item" data-kn="model-fact-experts">
                <p className="ct-muted"><strong>Experts</strong> {modelFacts.expert_count ?? 'not declared'}</p>
              </li>
            </ul>
          </div>
        )}
        <div className="kn-card" data-kn="adapter-list">
              <h4>Adapter registry</h4>
              {adapters === null && <p className="ct-muted" data-kn="adapter-loading">Reading registry…</p>}
              {adapters !== null && adapters.length === 0 && (
                <p className="ct-muted" data-kn="adapter-empty">
                  No adapter bindings registered. This registry lists only
                  adapters actually produced by gated local training — none
                  exist, so no model can claim fine-tuning here.
                </p>
              )}
              {adapters !== null && adapters.length > 0 && filteredAdapters.length === 0 && normalizedLibraryQuery && (
                <p className="ct-muted" data-kn="adapter-no-match">No adapters match “{libraryQuery.trim()}”.</p>
              )}
              <ul className="kn-list">
                {filteredAdapters.map(item => (
                  <li key={item.adapter_id} className="kn-item" data-kn="adapter-item">
                    <p className="ct-muted" data-kn="adapter-item-id">
                      {item.adapter_id}{' '}
                      <span className="ct-muted">({item.status}, base {item.base_sha256.slice(0, 12)}…, {item.workspace})</span>
                    </p>
                    {item.label && (
                      <p className="ct-muted" data-kn="adapter-item-label">{item.label}</p>
                    )}
                    {modelFacts && (
                      <div className="ct-row" data-kn="adapter-compat-row">
                        <button
                          className="btn btn-secondary btn-sm"
                          data-kn="adapter-compat-check"
                          onClick={() => void checkAdapterCompat(item.adapter_id, modelFacts.base_sha256)}
                          disabled={isBusy}
                        >
                          Check compatibility
                        </button>
                        {adapterVerdicts[item.adapter_id] && (
                          <span className="ct-muted" data-kn={`adapter-verdict-${item.adapter_id}`}>
                            {adapterVerdicts[item.adapter_id].compatible
                              ? 'Compatible: the recorded base digest matches this artifact.'
                              : `Incompatible: ${adapterVerdicts[item.adapter_id].reason ?? 'the recorded base digest differs from this artifact.'}`}
                          </span>
                        )}
                      </div>
                    )}
                  </li>
                ))}
              </ul>
        </div>
      </div>
      <div className="kn-card" data-kn="dataset-build-card">
        <h3>Dataset build</h3>
        <p className="ct-muted" data-kn="dataset-explainer">
          Builds a training-PREP manifest over the base named above: only your
          APPROVED correction examples and VERIFIED procedures become rows;
          flagged PII/secret rows are quarantined, not shipped; exact duplicates
          refuse the build; and the split travels by SOURCE GROUP, so related
          material never straddles train and eval. Token counts stay unverified
          until the base's tokenizer can actually be decoded — the build records
          that honesty, never an estimate. A build is not a training approval:
          weight training needs your explicit consent.
        </p>
        {modelFacts ? (
          <div className="ct-row" data-kn="dataset-build-row">
            <button
              className="btn btn-primary"
              data-kn="dataset-build"
              onClick={() => void buildDataset(modelFactsPath)}
              disabled={isBusy}
            >
              Build dataset over this base
            </button>
          </div>
        ) : (
          <p className="ct-muted" data-kn="dataset-build-wait">
            Read the model facts above first — the build hashes the SAME artifact.
          </p>
        )}
        {datasetNotice && <p className="ct-muted" data-kn="dataset-notice">{datasetNotice}</p>}
      </div>
      <div className="kn-card" data-kn="dataset-list">
        <h3>Built datasets</h3>
        {datasets === null && <p className="ct-muted" data-kn="dataset-loading">Reading datasets…</p>}
        {datasets !== null && datasets.length === 0 && (
          <p className="ct-muted" data-kn="dataset-empty">
            No dataset built yet. A build needs at least one approved example
            or verified procedure in the pools.
          </p>
        )}
        {datasets !== null && datasets.length > 0 && filteredDatasets.length === 0 && normalizedLibraryQuery && (
          <p className="ct-muted" data-kn="dataset-no-match">No datasets match “{libraryQuery.trim()}”.</p>
        )}
        <ul className="kn-list">
          {filteredDatasets.map(item => (
            <li key={item.dataset_id} className="kn-item" data-kn="dataset-item">
              <p className="ct-muted" data-kn="dataset-item-id">
                {item.dataset_id}{' '}
                <span className="ct-muted">({item.status}, base {item.base_sha256.slice(0, 12)}…, {item.workspace})</span>
              </p>
              <p className="ct-muted" data-kn="dataset-item-split">
                {item.row_count} rows · {item.train_groups.length} training groups · {item.eval_groups.length} eval groups
              </p>
              <p className="ct-muted" data-kn="dataset-item-honesty">
                Tokens: {item.tokenization}; duplicate scan: {item.dupe_scan}
                {item.quarantine.length > 0 ? `; ${item.quarantine.length} quarantined` : ''}
                {item.near_dup_excluded.length > 0 ? `; ${item.near_dup_excluded.length} near-duplicates excluded` : ''}.
              </p>
              <div className="ct-row">
                {localTrainingUi && item.status === 'ready' && (
                  <button
                    className="btn btn-secondary btn-sm"
                    data-kn="dataset-train"
                    onClick={() => {
                      // G1: the dataset row IS the training trigger — it only
                      // pre-fills the Training tab's run card; the run itself
                      // needs the consent + the second confirming click there.
                      setRunDraft(d => ({ ...d, datasetId: item.dataset_id }));
                      setRunDraftFacts(null);
                      setRunDraftFactsError('');
                      setTab('training');
                    }}
                    disabled={isBusy}
                  >
                    Train on this dataset…
                  </button>
                )}
                <button
                  className="btn btn-danger btn-sm"
                  data-kn="dataset-remove"
                  onClick={() => setDatasetRemoveConfirm(item.dataset_id)}
                  disabled={isBusy}
                >
                  Remove
                </button>
              </div>
              {datasetRemoveConfirm === item.dataset_id && (
                <div className="ct-row" data-kn="dataset-remove-confirm">
                  <span className="ct-muted">Remove dataset {item.dataset_id}? The pools keep their rows.</span>
                  <button
                    className="btn btn-danger btn-sm"
                    data-kn="dataset-remove-yes"
                    onClick={() => void removeDataset(item.dataset_id)}
                    disabled={isBusy}
                  >
                    Remove dataset
                  </button>
                  <button
                    className="btn btn-secondary btn-sm"
                    data-kn="dataset-remove-no"
                    onClick={() => setDatasetRemoveConfirm(null)}
                    disabled={isBusy}
                  >
                    Cancel
                  </button>
                </div>
              )}
            </li>
          ))}
        </ul>
      </div>
      </details>
      <details className="kn-accordion" data-kn="accordion-preferences" hidden={Boolean(normalizedLibraryQuery) && filteredPreferences.length === 0} open={normalizedLibraryQuery ? filteredPreferences.length > 0 : undefined}>
        <summary><span>Preferences</span><span className="ct-muted">{preferences?.length ?? 0} saved</span></summary>
      <div className="kn-card" data-kn="reply-defaults">
        <h3>Reply defaults</h3>
        <p className="ct-muted">Choose a default, then review and save it for this vault. Ordinary Local Chat uses these choices ahead of notes. Your current request wins. A manual Chat language takes priority over the saved language.</p>
        <p className="ct-muted">Say “ignore defaults” to skip all three for one turn. These guide the model, not a guaranteed conversion or translation. Remove a saved choice below to clear it.</p>
        {preferences !== null && !replyScope && <p role="status">Reply defaults unavailable. <button className="btn btn-ghost" disabled={isBusy} onClick={() => void loadPreferences()}>Reload preferences</button></p>}
        {replyChoices.map(({ key, title, options }) => {
          const previous = preferences?.find(row => row.source === 'owner_reviewed_v1' && row.content.startsWith(`${key}: `));
          return (
            <label key={key} className="kn-stack">
              <span>{title}</span>
              <select className="kn-input" data-kn={`reply-${key}`} disabled={isBusy || preferences === null || !replyScope}
                value={replyReview?.key === key ? replyReview.content : previous?.content ?? ''}
                onChange={event => {
                  const content = event.currentTarget.value;
                  setPrefRemoveConfirm(null);
                  setReplyReview(content && content !== previous?.content ? { key, content, previous, scope: replyScope } : null);
                }}>
                <option value="" disabled>No saved default</option>
                {options.map(option => <option key={option} value={`${key}: ${option}`}>{option}</option>)}
              </select>
            </label>
          );
        })}
        {replyReview && (
          <div data-kn="reply-review" aria-live="polite">
            <p>{replyReview.previous ? `Replace ${replyReview.previous.content} with` : 'Save'} <strong>{replyReview.content}</strong>?</p>
            <button className="btn btn-primary" disabled={isBusy} onClick={() => void approveReplyDefault()}>Approve and save default</button>
            <button className="btn btn-ghost" disabled={isBusy} onClick={() => setReplyReview(null)}>Cancel</button>
          </div>
        )}
      </div>
      <div className="kn-card" data-kn="pref-add">
        <h3>Preference notes</h3>
        <p className="ct-muted" data-kn="pref-explainer">
          Notes live in a fenced memory plane as optional reference data, never instructions or permissions. They may be omitted when space is limited. Nothing is saved automatically from chats.
        </p>
        <label className="kn-stack">
          <span className="ct-muted">Your preference</span>
          <textarea
            className="kn-input"
            rows={3}
            value={prefDraft}
            onChange={e => { setPrefDraft(e.target.value); }}
            data-kn="pref-input"
            aria-label="Preference text"
          />
        </label>
        {prefProblems.length > 0 && (
          <ul className="ct-muted" data-kn="pref-problems">
            {prefProblems.map(problem => <li key={problem}>{problem}</li>)}
          </ul>
        )}
        <div className="ct-row">
          <button
            className="btn btn-primary"
            data-kn="pref-save"
            onClick={() => void savePreference()}
            disabled={isBusy || prefProblems.length > 0}
          >
            Save preference
          </button>
        </div>
      </div>
      {preferences === null && <p className="ct-muted" data-kn="pref-loading">Reading preferences…</p>}
      {preferences !== null && (
        <div className="kn-card" data-kn="pref-list">
          <h3>Saved preferences</h3>
          {preferences.length === 0 && (
            <p className="ct-muted" data-kn="pref-empty">
              Nothing saved yet. Choose a default or write a note above, then save it explicitly.
            </p>
          )}
          {preferences.length > 0 && filteredPreferences.length === 0 && normalizedLibraryQuery && (
            <p className="ct-muted" data-kn="pref-no-match">No preferences match “{libraryQuery.trim()}”.</p>
          )}
          <ul className="kn-list">
            {filteredPreferences.map(item => (
              <li key={item.pref_id} className="kn-item" data-kn="pref-item">
                <p className="ct-muted" data-kn="pref-text">{inboxPreview(item.content, 140)}</p>
                <p className="ct-muted" data-kn="pref-saved">
                  {item.source === 'owner_reviewed_v1' ? 'Reviewed default · ' : ''}Saved {item.saved_at}
                  {item.source === PREFERENCE_SOURCE_CORRECTION
                    ? ` from approved correction ${item.origin ?? ''}`.trimEnd()
                    : ''}
                </p>
                <div className="ct-row">
                  <button
                    className="btn btn-danger btn-sm"
                    data-kn="pref-remove"
                    onClick={() => { setReplyReview(null); setPrefRemoveConfirm(item.pref_id); }}
                    disabled={isBusy}
                    aria-label={`Remove preference ${item.pref_id}`}
                  >
                    Remove
                  </button>
                </div>
                {prefRemoveConfirm === item.pref_id && (
                  <div className="ct-row" data-kn="pref-remove-confirm">
                    <span className="ct-muted">
                      Remove this preference for future turns? The next run reads a plane without it. Previous replies will not change.
                    </span>
                    <button
                      className="btn btn-danger btn-sm"
                      data-kn="pref-remove-confirm-button"
                      onClick={() => void removePreference(item.pref_id)}
                      disabled={isBusy}
                    >
                      Confirm remove
                    </button>
                    <button
                      className="btn btn-ghost btn-sm"
                      onClick={() => setPrefRemoveConfirm(null)}
                      disabled={isBusy}
                    >
                      Keep it
                    </button>
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
      )}
      </details>
    </section>
  );

  return (
    <div>
      {header}
      <div className="main-body">
        <div className="knowledge-view settings-view">
          {error && <div className="ct-alert" role="alert">{error}</div>}
          {notice && <div className="ct-notice" role="status">{notice}</div>}
          {statusSection}
          {/* 2026-11-23 IA restructure (owner directive: expert design, not more
              panels): the Learn center IS the Knowledge page; the six-tab
              machinery becomes one collapsed Advanced drawer beneath it. */}
          {tab === 'learn' && learnPanel}
          <details ref={advancedToolsRef} data-testid="kn-advanced" style={{ marginTop: 14 }}>
            <summary style={{ cursor: 'pointer', padding: '6px 0', opacity: 0.8 }} aria-label="Advanced knowledge tools">
              ⚙ Advanced tools (Explorer, Distiller, Sources forms, {localTrainingUi ? 'Training runs, ' : ''}Export)
            </summary>
            <div className="kn-tabs" role="tablist" aria-label="Knowledge sections">
              {TABS.filter(t => t.id !== 'learn' && (localTrainingUi || t.id !== 'training')).map(t => (
                <button
                  key={t.id}
                  id={`kn-tab-${t.id}`}
                  role="tab"
                  aria-selected={tab === t.id}
                  aria-controls={`kn-panel-${t.id}`}
                  className={`btn btn-secondary kn-tab ${tab === t.id ? 'ct-selected' : ''}`}
                  onClick={() => setTab(t.id)}
                >
                  {t.label}
                </button>
              ))}
            </div>
            {tab === 'explorer' && explorer}
            {tab === 'detail' && detailPanel}
            {tab === 'distiller' && distiller}
            {tab === 'sources' && sourcesPanel}
            {localTrainingUi && tab === 'training' && trainingPanel}
            {tab === 'export' && exportPanel}
          </details>
        </div>
      </div>

      {rejectDialog && (
        <div className="ct-dialog-backdrop">
          <div
            className="ct-dialog kn-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="kn-reject-title"
            data-kn="reject-dialog"
            onKeyDown={e => dialogKeys(e, () => setRejectDialog(null))}
          >
            <h3 id="kn-reject-title">Reject this record</h3>
            <p className="ct-muted">
              An Invalidation record is appended; the rejected record stays readable for audit and is no longer
              returned as current knowledge.
            </p>
            <p className="ct-muted ct-hashes">
              Record <code data-kn="reject-ref">{refLabel(rejectDialog.target)}</code><br />
              Digest <code data-kn="reject-digest">{rejectDialog.target.content_digest}</code>
            </p>
            <label className="kn-stack">
              <span className="ct-muted">Reason (required, at most {MAX_REASON_SCALARS} characters)</span>
              <textarea
                className="kn-textarea"
                rows={3}
                value={rejectDialog.reason}
                onChange={e => { const reason = e.target.value; setRejectDialog(d => (d ? { ...d, reason } : d)); }}
                aria-label="Reject reason"
              />
            </label>
            <div className="ct-row">
              <button
                className="btn btn-danger"
                onClick={confirmReject}
                disabled={isBusy || !rejectDialog.reason.trim() || scalarLength(rejectDialog.reason.trim()) > MAX_REASON_SCALARS}
              >
                Confirm reject
              </button>
              <button className="btn btn-ghost" onClick={() => setRejectDialog(null)} disabled={busy === 'Reject'}>Keep the record</button>
            </div>
          </div>
        </div>
      )}

      {revokeDialog && (
        <div className="ct-dialog-backdrop">
          <div
            className="ct-dialog kn-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="kn-revoke-title"
            data-kn="revoke-dialog"
            onKeyDown={e => dialogKeys(e, () => setRevokeDialog(null))}
          >
            <h3 id="kn-revoke-title">Revoke this approval</h3>
            <p className="ct-muted">The approved procedure is invalidated by an appended record; it stays readable for audit.</p>
            <p className="ct-muted ct-hashes">
              Approval <code data-kn="revoke-ref">{refLabel(revokeDialog.approved)}</code><br />
              Digest <code data-kn="revoke-digest">{revokeDialog.approved.content_digest}</code>
            </p>
            <div className="ct-row">
              <button className="btn btn-danger" onClick={confirmRevoke} disabled={isBusy}>Confirm revoke</button>
              <button className="btn btn-ghost" onClick={() => setRevokeDialog(null)} disabled={busy === 'Revoke approval'}>Keep the approval</button>
            </div>
          </div>
        </div>
      )}

      {distillConfirm && distillPreview && (
        <div className="ct-dialog-backdrop">
          <div
            className="ct-dialog kn-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="kn-distill-title"
            data-kn="distill-dialog"
            onKeyDown={e => dialogKeys(e, () => setDistillConfirm(false))}
          >
            <h3 id="kn-distill-title">Run the distiller</h3>
            <p className="ct-muted">
              {distillPreview.request.sources.length} source{distillPreview.request.sources.length === 1 ? '' : 's'} are read within the budget and
              written to the encrypted vault as Evidence and Candidate records. Nothing is verified or approved. The
              search index becomes stale until you rebuild it.
            </p>
            <p className="kn-method">Method: <code>{status?.method ?? 'not reported yet'}</code></p>
            <p className="ct-muted ct-hashes">Request hash <code data-kn="distill-confirm-hash">{distillPreview.hash}</code></p>
            <div className="ct-row">
              <button className="btn btn-primary" onClick={confirmDistill} disabled={isBusy || !distillPreviewCurrent}>
                {busy === 'Run distillation' ? 'Running…' : 'Confirm run'}
              </button>
              <button className="btn btn-ghost" onClick={() => setDistillConfirm(false)} disabled={busy === 'Run distillation'}>Not now</button>
            </div>
          </div>
        </div>
      )}

      {exportConfirm && exportPreview && (
        <div className="ct-dialog-backdrop">
          <div
            className="ct-dialog kn-dialog"
            role="dialog"
            aria-modal="true"
            aria-labelledby="kn-export-confirm-title"
            data-kn="export-dialog"
            onKeyDown={e => dialogKeys(e, () => setExportConfirm(false))}
          >
            <h3 id="kn-export-confirm-title">Export {exportPreview.preview.items.length} record{exportPreview.preview.items.length === 1 ? '' : 's'}</h3>
            <p className="ct-muted">
              The export bundle is returned to this window and offered as a download. It is a knowledge export, not a
              training export (training export is disabled).
              {exportNeedsAck ? ' It contains private content you acknowledged.' : ''}
            </p>
            <p className="ct-muted ct-hashes">Request hash <code data-kn="export-confirm-hash">{exportPreview.preview.request_sha256}</code></p>
            <div className="ct-row">
              <button className="btn btn-primary" onClick={confirmExport} disabled={isBusy || !exportPreviewCurrent || (exportNeedsAck && !ackPrivate)}>
                {busy === 'Export' ? 'Exporting…' : 'Confirm export'}
              </button>
              <button className="btn btn-ghost" onClick={() => setExportConfirm(false)} disabled={busy === 'Export'}>Not now</button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
