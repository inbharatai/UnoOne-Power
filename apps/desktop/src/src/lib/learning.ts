/**
 * Private Learning Engine Phase 1 — authorized learning sources (N1 in the
 * plan `UNOONE-PRIVATE-LEARNING-PLAN-2026-11-07.md`), typed IPC wrappers and
 * pure helpers.
 *
 * The types mirror the serde shapes of the backend `LearningSource` record
 * (`learning_sources.rs`, kind-tagged vault MEMORY records). Argument keys go
 * snake_case → camelCase exactly like `src/lib/knowledge.ts`.
 *
 * The two consent flags are SEPARATE (plan §4-E): `include_in_retrieval` feeds
 * retrieval/distillation; `training_eligible` may feed dataset preparation for
 * weight training and only flips through the explicit consent command that
 * requires the exact consent sentence (`TRAINING_CONSENT_SENTENCE`).
 */
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import type { ModelConfig } from './tauri';

function snakeToCamelKey(key: string): string {
  return key.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase());
}

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  // Drop explicit-undefined values the way real JSON IPC does — an
  // `include_in_retrieval: undefined` must never reach serde as a key.
  const filtered = args
    ? Object.fromEntries(Object.entries(args).filter(([, v]) => v !== undefined))
    : undefined;
  const converted = filtered
    ? Object.fromEntries(Object.entries(filtered).map(([k, v]) => [snakeToCamelKey(k), v]))
    : filtered;
  return tauriInvoke<T>(command, converted);
}

/** The Phase-1 source-registry + inbox command surface (`main.rs`). */
export const LEARNING_COMMANDS = {
  sourceList: 'learning_source_list',
  sourceUpsert: 'learning_source_upsert',
  sourceRemove: 'learning_source_remove',
  sourceAuthorizeTraining: 'learning_source_authorize_training',
  inboxStage: 'learning_inbox_stage',
  inboxList: 'learning_inbox_list',
  inboxRemove: 'learning_inbox_remove',
  correctionCapture: 'learning_correction_capture',
  correctionList: 'learning_correction_list',
  correctionRemove: 'learning_correction_remove',
  correctionApprove: 'learning_correction_approve',
  correctionExamples: 'learning_correction_examples',
  preferenceSave: 'learning_preference_save',
  preferenceList: 'learning_preference_list',
  preferenceRemove: 'learning_preference_remove',
  skillSave: 'learning_skill_save',
  skillRevise: 'learning_skill_revise',
  skillList: 'learning_skill_list',
  skillVerify: 'learning_skill_verify',
  skillRemove: 'learning_skill_remove',
  skillBuiltinInstall: 'learning_skill_builtin_install',
  skillCatalogList: 'learning_skill_catalog_list',
  skillCatalogApprove: 'learning_skill_catalog_approve',
  skillCatalogRemove: 'learning_skill_catalog_remove',
  skillAutoBuild: 'learning_skill_autobuild',
  modelFacts: 'learning_model_facts',
  adapterList: 'learning_adapter_list',
  adapterCompat: 'learning_adapter_compat_check',
  adapterRemove: 'learning_adapter_remove',
  datasetBuild: 'learning_dataset_build',
  datasetList: 'learning_dataset_list',
  datasetRemove: 'learning_dataset_remove',
  trainingAdmission: 'learning_training_admission',
  trainingCompatibility: 'learning_training_compatibility',
  progressSummary: 'learning_progress_summary',
  trainingConsentStatus: 'learning_training_consent_status',
  trainingConsentGrant: 'learning_training_consent_grant',
  trainingConsentRevoke: 'learning_training_consent_revoke',
  trainingStatus: 'learning_training_status',
  trainingStart: 'learning_training_start',
  trainingCancel: 'learning_training_cancel',
  adapterAttach: 'learning_adapter_attach',
} as const;

/** The exact sentence the backend requires for the G3 TRAIN-workload consent
 *  (mirrors `main.rs::TRAINING_WORKLOAD_CONSENT_SENTENCE` byte-for-byte). */
export const TRAINING_WORKLOAD_CONSENT_SENTENCE =
  'I authorize UnoOne to fine-tune the declared base model on this machine using only rows I approved in the selected dataset, and to let my assistant load the resulting adapter.';

export type WorkspaceScope = 'personal' | 'company';

/** Mirrors `learning_sources::LearningSource` (serde snake_case). */
export interface LearningSource {
  kind: string;
  schema: number;
  source_id: string;
  label: string;
  root: string;
  include_in_retrieval: boolean;
  training_eligible: boolean;
  workspace: WorkspaceScope | string;
  created_at: string;
  updated_at: string;
}

export interface SourceListReply {
  sources: LearningSource[];
}
export interface SavedSourceReply {
  saved: boolean;
  source: LearningSource;
}
export interface RemovedSourceReply {
  removed: number;
}
export interface TrainingAuthReply {
  source_id: string;
  training_eligible: boolean;
}

/**
 * Normalize a folder root for matching the same user-supplied path across
 * Connect and multi-connect. This is lexical identity only; the backend still
 * enforces the live folder grant before any file read.
 */
export function normalizeLearningFolderRoot(root: string): string {
  const value = root.trim().replace(/^['"]|['"]$/g, '');
  const windowsPath = /^[a-z]:[\\/]/i.test(value) || value.startsWith('\\\\') || value.includes('\\');
  if (windowsPath) {
    const normalized = value.replace(/\//g, '\\').toLowerCase();
    if (/^[a-z]:\\+$/i.test(normalized)) return `${normalized.slice(0, 2)}\\`;
    return normalized.replace(/\\+$/g, '');
  }
  return value.replace(/\/+$/g, '') || '/';
}

/** Stable, bounded source id keyed by the whole folder path, not just its
 * basename. The 96-bit non-cryptographic fingerprint is an identifier, never
 * a security check; the backend owns authorization and path validation. */
export function learningFolderSourceId(root: string): string {
  const normalized = normalizeLearningFolderRoot(root);
  const basename = normalized.split(/[\\/]/).filter(Boolean).at(-1) || 'source';
  const slug = basename.normalize('NFKD').replace(/[\u0300-\u036f]/g, '')
    .toLowerCase().replace(/[^a-z0-9_-]+/g, '-').replace(/^-+|-+$/g, '').slice(0, 30) || 'source';
  const bytes = new TextEncoder().encode(normalized);
  const mask = (1n << 64n) - 1n;
  const hash = (seed: bigint) => {
    let value = seed;
    for (const byte of bytes) value = ((value ^ BigInt(byte)) * 0x100000001b3n) & mask;
    return value.toString(16).padStart(16, '0');
  };
  const fingerprint = `${hash(0xcbf29ce484222325n)}${hash(0x84222325cbf29ce4n)}`.slice(0, 24);
  return `folder-${slug}-${fingerprint}`;
}

export function sameLearningFolderRoot(left: string, right: string): boolean {
  return normalizeLearningFolderRoot(left) === normalizeLearningFolderRoot(right);
}

/** The exact sentence the backend requires for training consent. */
export const TRAINING_CONSENT_SENTENCE =
  'I authorize UnoOne to prepare this source\'s material for local model training on this machine.';

/** Mirrors `learning_inbox::LearningInboxItem` (serde snake_case). */
export interface LearningInboxItem {
  kind: string;
  schema: number;
  item_id: string;
  source_id: string;
  label: string;
  text: string;
  content_sha256: string;
  byte_len: number;
  revision: number;
  license: string;
  privacy: string;
  topics: string[];
  status: string;
  near_duplicate_of: string | null;
  near_duplicate_cosine: number | null;
  dupe_scan: string;
  captured_at: string;
  updated_at: string;
}

export interface InboxListReply {
  items: LearningInboxItem[];
}
export interface StagedReply {
  item: LearningInboxItem;
}

export const INBOX_MAX_ITEM_BYTES = 512 * 1024;

/** Declared correction types (plan §Part G: separated, never merged). */
export const CORRECTION_TYPES = ['factual', 'preference', 'workflow'] as const;
export type CorrectionType = (typeof CORRECTION_TYPES)[number];
/** Fresh capture (never merged); approve is the ONLY explicit, user-driven
 * promotion. The captured status string rides the backend contract verbatim —
 * the FE filters on approved_example only, so no front-side copy of 'captured'
 * is needed (the dead duplicate was removed in the git-readiness sweep). */
export const CORRECTION_STATUS_APPROVED = 'approved_example';
export const CORRECTION_MAX_TEXT_BYTES = 256 * 1024;

/** Mirrors `learning_corrections::LearningCorrection` (serde snake_case). */
export interface LearningCorrection {
  kind: string;
  schema: number;
  correction_id: string;
  conversation_id: string | null;
  turn_ref: string | null;
  original_text: string;
  corrected_text: string;
  declared_type: string;
  repeat_count: number;
  status: string;
  approved_at: string | null;
  workspace: string;
  captured_at: string;
  updated_at: string;
}

export interface CorrectionListReply {
  corrections: LearningCorrection[];
}
export interface CapturedReply {
  correction: LearningCorrection;
}
export interface ExamplesReply {
  examples: LearningCorrection[];
}

export const PREFERENCE_MAX_TEXT_BYTES = 8 * 1024;
/** Attribute value `learning_preferences.rs` writes on correction-promoted rows. */
export const PREFERENCE_SOURCE_CORRECTION = 'correction';

/** Mirrors `learning_preferences::PreferenceView` (serde snake_case). */
export interface PreferenceView {
  pref_id: string;
  content: string;
  source: string;
  origin: string | null;
  saved_at: string;
}

export interface PreferenceListReply {
  preferences: PreferenceView[];
}
export interface SavedPreferenceReply {
  preference: PreferenceView;
}

/** Workflow-type corrections promote into the skill ladder (plan §4-3). */
export const CORRECTION_TYPE_WORKFLOW = 'workflow';
export const SKILL_MAX_TITLE_BYTES = 512;
export const SKILL_MAX_STEPS_BYTES = 32 * 1024;
export const SKILL_STATUS_PROPOSED = 'proposed';
export const SKILL_STATUS_VERIFIED = 'verified';
/** The fixed attestation sentence recorded verbatim in every receipt. */
export const SKILL_ATTESTATION_SENTENCE =
  'I performed these steps and they worked as written.';

/** Mirrors `learning_skills::LearningSkill` (serde snake_case). */
export interface LearningSkill {
  kind: string;
  schema: number;
  skill_id: string;
  title: string;
  steps: string;
  status: string;
  receipt: {
    verified_at: string;
    checks: string[];
    content_sha256: string;
    attestation: string;
  } | null;
  origin_correction_id: string | null;
  workspace: string;
  created_at: string;
  updated_at: string;
}

export interface SkillListReply {
  skills: LearningSkill[];
}
export interface SavedSkillReply {
  skill: LearningSkill;
}

/** Mirrors the inert, encrypted imported-workflow candidate record. */
export interface ImportedSkill {
  kind: string;
  schema: number;
  skill_key: string;
  catalog_id: string;
  name: string;
  version: string;
  category: string;
  description: string;
  requested_capabilities: string[];
  capability_mapping: string;
  /** Build-level unsupported declarations, added by the catalog-list view. */
  unavailable_capabilities?: string[];
  origin: string;
  source_run_count: number;
  observed_tool_ids: string[];
  content: string;
  content_sha256: string;
  bundle_sha256: string;
  status: 'candidate' | 'approved_guidance' | string;
  approval_sha256: string | null;
  imported_at: string;
  approved_at: string | null;
  updated_at: string;
}
export interface ImportedSkillListReply { skills: ImportedSkill[]; locked?: boolean }
export interface ImportedSkillReply { skill: ImportedSkill }
export interface CoreSkillInstallReply { added: number; enabled: number; already_enabled: number; total: number }
export interface AutoSkillBuildReply { created: number; suggestions: number; history_records_scanned: number }

/** Mirrors `model_compat::BaseFacts` (serde snake_case; undeclared = null). */
export interface LearningBaseFacts {
  artifact_path: string;
  base_sha256: string;
  architecture: string | null;
  file_type: number | null;
  quant_label: string;
  tokenizer_ggml_model: string | null;
  tokens_count: number | null;
  native_context: number | null;
  expert_count: number | null;
  read_at: string;
}
export interface ModelFactsReply {
  facts: LearningBaseFacts;
}
export interface TrainingCompatibilityReply {
  compatible: boolean;
  reason: string | null;
}

/** Mirrors `training_admission::TrainingGate` / verdict (plan §J). A gate
 * refuses or stays UNMEASURED rather than passing on an assumed pass. */
export interface TrainingGateReport {
  name: string;
  status: { Pass: [] } | { Refused: string } | { Unmeasured: string };
}
export interface TrainingAdmissionVerdict {
  admitted: boolean;
  gates: TrainingGateReport[];
}
export interface TrainingAdmissionReply {
  artifact_bytes: number;
  workload_consent_present: boolean;
  measurements: {
    total_ram_bytes: number | null;
    available_ram_bytes: number | null;
    commit_available_bytes: number | null;
    free_vram_bytes: number | null;
    usable_storage_bytes: number | null;
  };
  verdict: TrainingAdmissionVerdict;
}

/** Read-only teaching summary for the Training tab (Training-progress design
 * 2026-11-08). Every field is a REAL count from the live vault records; the
 * weight_training.status is computed from the workload-consent record, never
 * a constant. No percentage exists here by design: a "% learned" only
 * appears from a real baseline-vs-candidate evaluation (thresholds sheet). */
export interface MaterialReadiness {
  sources_total: number;
  sources_retrieval_enabled: number;
  sources_training_eligible: number;
  sources_personal: number;
  sources_company: number;
  inbox_total: number;
  inbox_near_duplicate_flagged: number;
  corrections_total: number;
  corrections_approved: number;
  preferences_total: number;
  skills_total: number;
  skills_verified: number;
  datasets_total: number;
  datasets_ready_personal: number;
  datasets_ready_company: number;
  dataset_rows_total: number;
  adapters_registered: number;
}
export interface WeightTrainingStatus {
  status: 'not_provisioned' | 'consent_recorded' | string;
  detail: string;
}
export interface LearningProgressSummary {
  material: MaterialReadiness;
  weight_training: WeightTrainingStatus;
  /** True when the vault is locked — the counts read all-zero honestly. */
  locked?: boolean;
}

/** Mirrors `model_compat::AdapterEntry` (Phase 4 writes these; Phase 3 list). */
export interface LearningAdapterEntry {
  kind: string;
  schema: number;
  adapter_id: string;
  adapter_sha256: string;
  base_sha256: string;
  status: string;
  label: string | null;
  workspace: string;
  registered_at: string;
  updated_at: string;
}
export interface AdapterListReply {
  adapters: LearningAdapterEntry[];
}
export interface AdapterCompatReply {
  compatible: boolean;
  reason?: string;
}

/** Mirrors `learning_dataset::NearDupExcluded` (serde snake_case). */
export interface LearningNearDupExcluded {
  kept_sha256: string;
  lost_sha256: string;
  cosine: number;
}

/** Mirrors `learning_dataset::QuarantinedRow` (serde snake_case). */
export interface LearningQuarantinedRow {
  content_sha256: string;
  kind: string;
  origin_ref: string;
  reason: string;
}

/** Mirrors `learning_dataset::LearningDatasetManifest` (serde snake_case). */
export interface LearningDatasetManifest {
  kind: string;
  schema: number;
  dataset_id: string;
  base_sha256: string;
  status: string;
  tokenization: string;
  row_count: number;
  train_groups: string[];
  eval_groups: string[];
  dupe_scan: string;
  quarantine: LearningQuarantinedRow[];
  near_dup_excluded: LearningNearDupExcluded[];
  workspace: string;
  created_at: string;
  updated_at: string;
}

export interface DatasetBuildReply {
  dataset: LearningDatasetManifest;
}
export interface DatasetListReply {
  datasets: LearningDatasetManifest[];
}

// ------------------------------------------------------------------ Phase 4
// The trainer lane. Every shape mirrors a serde struct; nothing here invents
// states — statuses are carried verbatim from the backend ledger.

/** Mirrors `training_runtime::TrainerRuntimeResolved` (verified leaf). */
export interface TrainerRuntimeResolved {
  leaf_root: string;
  python_exe: string;
  worker_py: string;
  entries: number;
  manifest_sha256: string;
  python_version: string | null;
  torch_build: string | null;
}
/** The runtime block in a status reply: resolved OR an honest unprovisioned. */
export type TrainingRuntimeStatus =
  | ({ provisioned: true } & TrainerRuntimeResolved)
  | { provisioned: false; reason: string };

/** Mirrors `model_compat::AdapterEntry` (same vault record, training lane list). */
export interface TrainingAdapterEntry {
  kind: string;
  schema: number;
  adapter_id: string;
  adapter_sha256: string;
  base_sha256: string;
  status: string;
  label: string | null;
  workspace: string;
  registered_at: string;
  updated_at: string;
}

/** Pull usable (step, loss) points out of progress.jsonl events, in order. */
export function usableLossPoints(
  events: TrainingProgressEvent[] | null | undefined,
): { step: number; loss: number }[] {
  return (events ?? [])
    .map(e => ({ step: e.step, loss: e.loss }))
    .filter((p): p is { step: number; loss: number } =>
      typeof p.step === 'number' && typeof p.loss === 'number');
}

/** Mirrors `training_job`'s status constants verbatim (RUST WRITES LOWERCASE —
 *  the 2026-11-11 audit caught a `'COMPLETED'` comparison that never matched a
 *  real record, hiding the measured result and the attach offer). */
export const JOB_STATUS_COMPLETED = 'completed';
export const JOB_STATUS_EVAL_REJECTED = 'eval_rejected';

/** Mirrors `training_job::TrainingJobRecord` (serde snake_case). */
export interface TrainingJobRecord {
  kind: string;
  schema: number;
  job_id: string;
  dataset_id: string;
  base_sha256: string;
  base_artifact_path: string;
  workspace: string;
  status: string;
  /** Track B-1: the backend registry id this job was admitted under
   *  (older records read back as "pre-registry"). */
  backend_id: string;
  consented_at: string;
  admission: unknown;
  serving_template: ModelConfig | null;
  stage_notes: string[];
  adapter_sha256: string | null;
  adapter_path: string | null;
  adapter_gguf_sha256: string | null;
  eval_verdict: unknown;
  loss_tail: unknown;
  created_at: string;
  updated_at: string;
  finished_at: string | null;
}

/** Mirrors `training_job::JobPollOutcome`. */
export interface TrainingPollOutcome {
  status_changed: boolean;
  job_id: string;
  new_status: string;
  notes: string[];
  loss_tail: unknown;
}

/** One line of a job's progress.jsonl (`read_loss_tail` carries the last). */
export interface TrainingProgressEvent {
  event: string;
  step?: number;
  total?: number;
  loss?: number;
  lr?: number;
  error?: string;
  ts?: string;
  [k: string]: unknown;
}

/** `live_job_info()` is a (job_id, started_at) tuple or null. */
export type LiveJobInfo = [string, string] | null;

/** Mirrors the `learning_training_status` JSON envelope. */
export interface TrainingStatusReply {
  runtime: TrainingRuntimeStatus;
  consent: { present: boolean; consented_at: string | null; sentence: string };
  live_job: LiveJobInfo;
  poll: TrainingPollOutcome;
  jobs: TrainingJobRecord[];
  adapters: TrainingAdapterEntry[];
  adapters_root: string;
  datasets: LearningDatasetManifest[];
  auto_tune_proposal: boolean;
  /** Mirrors the envelope's `loss_histories`: decimated loss series per job_id
   *  (read fresh from each job tree; absent when the tree is gone). */
  loss_histories?: { [job_id: string]: TrainingProgressEvent[] } | null;
}

/** Mirrors the `learning_training_start` reply. */
export interface TrainingStartReply {
  job: TrainingJobRecord;
}

/** Mirrors `learning_adapter_attach`: the renderer sends this exact
 *  digest-bound config through the ordinary start-model lane. */
export interface AdapterAttachReply {
  attached: boolean;
  note: string;
  config: ModelConfig;
}


export const learningApi = {
  list: () => invoke<SourceListReply>(LEARNING_COMMANDS.sourceList),
  upsert: (input: {
    source_id: string;
    label: string;
    root: string;
    workspace: WorkspaceScope | string;
    include_in_retrieval?: boolean;
    created_at?: string;
  }) =>
    invoke<SavedSourceReply>(LEARNING_COMMANDS.sourceUpsert, {
      source_id: input.source_id,
      label: input.label,
      root: input.root,
      workspace: input.workspace,
      include_in_retrieval: input.include_in_retrieval,
      created_at: input.created_at,
    }),
  remove: (source_id: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.sourceRemove, { source_id }),
  authorizeTraining: (source_id: string, authorize: boolean, consent_sentence: string) =>
    invoke<TrainingAuthReply>(LEARNING_COMMANDS.sourceAuthorizeTraining, {
      source_id,
      authorize,
      consent_sentence,
    }),
  inboxStage: (input: {
    source_id: string;
    label: string;
    text: string;
    license?: string;
    topics?: string[];
  }) =>
    invoke<StagedReply>(LEARNING_COMMANDS.inboxStage, {
      source_id: input.source_id,
      label: input.label,
      text: input.text,
      license: input.license,
      topics: input.topics,
    }),
  inboxList: () => invoke<InboxListReply>(LEARNING_COMMANDS.inboxList),
  inboxRemove: (item_id: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.inboxRemove, { item_id }),
  correctionCapture: (input: {
    original_text: string;
    corrected_text: string;
    declared_type: CorrectionType | string;
    conversation_id?: string;
    turn_ref?: string;
    workspace?: string;
  }) =>
    invoke<CapturedReply>(LEARNING_COMMANDS.correctionCapture, {
      original_text: input.original_text,
      corrected_text: input.corrected_text,
      declared_type: input.declared_type,
      conversation_id: input.conversation_id,
      turn_ref: input.turn_ref,
      workspace: input.workspace,
    }),
  correctionList: () => invoke<CorrectionListReply>(LEARNING_COMMANDS.correctionList),
  correctionRemove: (correction_id: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.correctionRemove, { correction_id }),
  correctionApprove: (correction_id: string) =>
    invoke<CapturedReply>(LEARNING_COMMANDS.correctionApprove, { correction_id }),
  correctionExamples: () => invoke<ExamplesReply>(LEARNING_COMMANDS.correctionExamples),
  preferenceSave: (input: { text: string; origin_correction_id?: string }) =>
    invoke<SavedPreferenceReply>(LEARNING_COMMANDS.preferenceSave, {
      text: input.text,
      origin_correction_id: input.origin_correction_id,
    }),
  preferenceList: () => invoke<PreferenceListReply>(LEARNING_COMMANDS.preferenceList),
  preferenceRemove: (pref_id: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.preferenceRemove, { pref_id }),
  skillSave: (input: { title: string; steps: string; origin_correction_id?: string }) =>
    invoke<SavedSkillReply>(LEARNING_COMMANDS.skillSave, {
      title: input.title,
      steps: input.steps,
      origin_correction_id: input.origin_correction_id,
    }),
  skillRevise: (input: { skill_id: string; title: string; steps: string; expected_revision: string }) =>
    invoke<SavedSkillReply>(LEARNING_COMMANDS.skillRevise, input),
  skillList: () => invoke<SkillListReply>(LEARNING_COMMANDS.skillList),
  skillVerify: (skill_id: string, expected_revision: string) =>
    invoke<SavedSkillReply>(LEARNING_COMMANDS.skillVerify, { skill_id, expected_revision }),
  skillRemove: (skill_id: string, expected_revision: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.skillRemove, { skill_id, expected_revision }),
  skillBuiltinInstall: () =>
    invoke<CoreSkillInstallReply>(LEARNING_COMMANDS.skillBuiltinInstall),
  skillCatalogList: () => invoke<ImportedSkillListReply>(LEARNING_COMMANDS.skillCatalogList),
  skillCatalogApprove: (skill_key: string, expected_revision: string) =>
    invoke<ImportedSkillReply>(LEARNING_COMMANDS.skillCatalogApprove, { skill_key, expected_revision }),
  skillCatalogRemove: (skill_key: string, expected_revision: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.skillCatalogRemove, { skill_key, expected_revision }),
  skillAutoBuild: (allow_history_analysis: boolean) =>
    invoke<AutoSkillBuildReply>(LEARNING_COMMANDS.skillAutoBuild, { allow_history_analysis }),
  modelFacts: (artifact_path: string) =>
    invoke<ModelFactsReply>(LEARNING_COMMANDS.modelFacts, { artifact_path }),
  trainingCompatibility: (artifact_path: string) =>
    invoke<TrainingCompatibilityReply>(LEARNING_COMMANDS.trainingCompatibility, { artifact_path }),
  adapterList: () => invoke<AdapterListReply>(LEARNING_COMMANDS.adapterList),
  adapterCompat: (base_sha256: string, adapter_id: string) =>
    invoke<AdapterCompatReply>(LEARNING_COMMANDS.adapterCompat, {
      base_sha256,
      adapter_id,
    }),
  adapterRemove: (adapter_id: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.adapterRemove, { adapter_id }),
  datasetBuild: (artifact_path: string) =>
    invoke<DatasetBuildReply>(LEARNING_COMMANDS.datasetBuild, { artifact_path }),
  datasetList: () => invoke<DatasetListReply>(LEARNING_COMMANDS.datasetList),
  datasetRemove: (dataset_id: string) =>
    invoke<RemovedSourceReply>(LEARNING_COMMANDS.datasetRemove, { dataset_id }),
  // Read-only live probe (plan §J): measures, never trains.
  trainingAdmission: (artifact_path: string) =>
    invoke<TrainingAdmissionReply>(LEARNING_COMMANDS.trainingAdmission, { artifact_path }),
  // Read-only teaching summary (Training-progress design): counts only.
  progressSummary: () =>
    invoke<LearningProgressSummary>(LEARNING_COMMANDS.progressSummary),
  // ---- Phase-4 trainer lane (G1/G3/G5-gated; the consent command byte-
  // matches TRAINING_WORKLOAD_CONSENT_SENTENCE — a paraphrase is refused).
  trainingConsentStatus: () =>
    invoke<{ present: boolean; consented_at: string | null; revoked: boolean; sentence: string }>(
      LEARNING_COMMANDS.trainingConsentStatus,
    ),
  trainingConsentGrant: (ack: string, note?: string) =>
    invoke<{ granted: boolean }>(LEARNING_COMMANDS.trainingConsentGrant, {
      ack,
      note,
    }),
  trainingConsentRevoke: () =>
    invoke<{ revoked: boolean }>(LEARNING_COMMANDS.trainingConsentRevoke),
  // The tab's single status read: it also ADVANCES any live pipeline (the
  // backend poll is a side effect of this read, by design).
  trainingStatus: () => invoke<TrainingStatusReply>(LEARNING_COMMANDS.trainingStatus),
  trainingStart: (dataset_id: string, workspace: string, artifact_path: string) =>
    invoke<TrainingStartReply>(LEARNING_COMMANDS.trainingStart, {
      dataset_id,
      workspace,
      artifact_path,
    }),
  trainingCancel: () =>
    invoke<{ cancelRequested: boolean }>(LEARNING_COMMANDS.trainingCancel),
  adapterAttach: (adapter_path: string, artifact_path: string) =>
    invoke<AdapterAttachReply>(LEARNING_COMMANDS.adapterAttach, {
      adapter_path,
      artifact_path,
    }),
};

/** Client-side bounds for staging one inbox item (the backend re-checks). */
export function stageInboxProblems(input: {
  source_id: string;
  label: string;
  text: string;
}): string[] {
  const out: string[] = [];
  if (!input.source_id.trim()) out.push('Pick a registered, retrieval-enabled source.');
  const label = input.label.trim();
  if (!label || label.length > 128) out.push('The title must be 1–128 characters.');
  const text = input.text.trim();
  if (!text) out.push('Paste or type the material to stage.');
  if (new TextEncoder().encode(text).length > INBOX_MAX_ITEM_BYTES) {
    out.push('One staged item is at most 512 KiB — split the material.');
  }
  return [...new Set(out)];
}

/** Short honest preview of staged material (never the whole item in a list). */
export function inboxPreview(text: string, max = 140): string {
  const compact = text.replace(/\s+/g, ' ').trim();
  return compact.length <= max ? compact : `${compact.slice(0, max)}…`;
}

/** Client-side bounds for one correction pair (the backend re-checks). */
export function correctionProblems(input: {
  original_text: string;
  corrected_text: string;
  declared_type: string;
}): string[] {
  const out: string[] = [];
  const original = input.original_text.trim();
  const corrected = input.corrected_text.trim();
  if (!original) out.push('Capture what it used to say — the original is part of the record.');
  if (!corrected) out.push('Capture what it should say — the corrected text is required.');
  for (const [name, text] of [
    ['the original', original],
    ['the corrected text', corrected],
  ] as const) {
    if (new TextEncoder().encode(text).length > CORRECTION_MAX_TEXT_BYTES) {
      out.push(`Each text is at most 256 KiB — ${name} is too large. Split the correction.`);
    }
  }
  if (!CORRECTION_TYPES.includes(input.declared_type as CorrectionType)) {
    out.push('Pick a type: factual, preference or workflow.');
  }
  if (original && corrected && original === corrected) {
    out.push('The corrected text is identical to the original; nothing to learn.');
  }
  return [...new Set(out)];
}

/** Client-side bounds for one explicit preference (the backend re-checks). */
export function preferenceProblems(text: string): string[] {
  const out: string[] = [];
  const trimmed = text.trim();
  if (!trimmed) out.push('Type the instruction you want saved as your preference.');
  if (text.length > PREFERENCE_MAX_TEXT_BYTES) {
    out.push('One preference is at most 8192 bytes — split it.');
  }
  return [...new Set(out)];
}

/** Client-side bounds for one procedure capture (the backend re-checks). */
export function skillProblems(title: string, steps: string): string[] {
  const out: string[] = [];
  if (!title.trim()) out.push('Give the procedure a title.');
  if (title.includes('\0') || steps.includes('\0')) out.push('Remove the hidden null character.');
  if (new TextEncoder().encode(title).length > SKILL_MAX_TITLE_BYTES) {
    out.push('The title is at most 512 bytes — shorten it.');
  }
  if (!steps.trim()) out.push('Write at least one step.');
  if (new TextEncoder().encode(steps).length > SKILL_MAX_STEPS_BYTES) {
    out.push('One procedure carries at most 32 KiB — split it.');
  }
  return [...new Set(out)];
}

// ---------------------------------------------------------------- pure helpers

/** Client-side bounds matching the backend validation (the server re-checks). */
export function sourceInputProblems(input: {
  source_id: string;
  label: string;
  root: string;
  workspace: string;
}): string[] {
  const out: string[] = [];
  const id = input.source_id.trim().toLowerCase();
  if (!id || id.length > 64 || !/^[a-z0-9_-]+$/.test(id)) {
    out.push('The id must be a short lowercase slug: letters, digits, "-" or "_" (at most 64).');
  }
  const label = input.label.trim();
  if (!label || label.length > 128) out.push('The label must be 1–128 characters.');
  const root = input.root.trim();
  if (!root || root.length > 4096 || root.includes('\0')) {
    out.push('The folder must be a non-empty granted path (at most 4096 characters).');
  }
  if (input.workspace !== 'personal' && input.workspace !== 'company') {
    out.push('The workspace must be "personal" or "company".');
  }
  return [...new Set(out)];
}

export const WORKSPACE_OPTIONS: { value: WorkspaceScope; label: string }[] = [
  { value: 'personal', label: 'Personal (just the vault owner)' },
  { value: 'company', label: 'Company (organization-permitted material)' },
];

/** "Recently touched" wording for the history list (ISO strings compare fine). */
export const newerUpdatedFirst = (a: LearningSource, b: LearningSource) =>
  b.updated_at.localeCompare(a.updated_at);
