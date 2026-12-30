import {preference} from './appearance';
/**
 * UnoOne Power — Tauri API bindings
 * Type-safe bridge between React frontend and Rust backend
 *
 * In production (Tauri runtime available), all calls go to the Rust backend.
 * In development without Tauri, calls throw errors — no mock data.
 */

import { invoke as tauriInvoke, convertFileSrc } from '@tauri-apps/api/core';

export interface VaultInfo {
  detected: boolean;
  /** Optional for older explicit drive backends. Root is logical, not a readiness claim. */
  storage_kind?: 'local' | 'legacy_drive';
  install_root?: string;
  local_vault_state?: 'new' | 'locked' | 'interrupted';
  assets_ready?: boolean;
  vault_root: string;
  vault_id: string;
  startup_state: StartupPhase;
  validation_failures: ValidationFailure[];
}

export type StartupPhase =
  | 'STARTING'
  | 'LOCAL_SETUP'
  | 'LOCAL_RECOVERY'
  | 'WAITING_FOR_PAI'
  | 'VALIDATING_PAI'
  | 'PAI_INVALID'
  | 'PAI_CONNECTED'
  // BootGate passed: identity + runtime executables verified. The model may
  // start now from the digest-verified host cache while the full asset sweep
  // continues in the background (it ends in PAI_CONNECTED).
  | 'BOOT_ASSETS_VERIFIED'
  | 'CHECKING_ASSETS'
  | 'WAITING_FOR_UNLOCK'
  | 'UNLOCKING'
  | 'SCANNING_HOST'
  | 'SELECTING_BACKEND'
  | 'STARTING_MODEL'
  | 'VERIFYING_MODEL'
  | 'READY'
  | 'LIMITED_MODE'
  | 'DISCONNECTED'
  | 'ERROR';

// Wording law (2026-11-05): the startup banner is the one surface EVERY user
// sees, so phases render as plain user language — never raw enum text like
// "WAITING FOR PAI" (the `pai`/`PAI` and `USB` names are internal-only legacy
// identifiers that must not leak into user-facing strings).
const STARTUP_PHASE_LABELS: Record<StartupPhase, string> = {
  STARTING: 'UnoOne is starting…',
  LOCAL_SETUP: 'Setting up the local vault…',
  LOCAL_RECOVERY: 'Recovering the local vault…',
  WAITING_FOR_PAI: 'Looking for the UnoOne package…',
  VALIDATING_PAI: 'Verifying the UnoOne package…',
  PAI_INVALID: 'The UnoOne package failed verification',
  PAI_CONNECTED: 'Package verified',
  BOOT_ASSETS_VERIFIED: 'Boot assets verified — starting early…',
  CHECKING_ASSETS: 'Checking package assets…',
  WAITING_FOR_UNLOCK: 'Waiting for you to unlock the vault',
  UNLOCKING: 'Unlocking the vault…',
  SCANNING_HOST: 'Scanning the host…',
  SELECTING_BACKEND: 'Selecting the backend…',
  STARTING_MODEL: 'Starting the model…',
  VERIFYING_MODEL: 'Verifying the model…',
  READY: 'Ready',
  LIMITED_MODE: 'Running in limited mode',
  DISCONNECTED: 'Disconnected',
  ERROR: 'Startup error',
};

export function startupPhaseLabel(phase: StartupPhase | string): string {
  return STARTUP_PHASE_LABELS[phase as StartupPhase] ?? 'UnoOne is starting…';
}

export interface ValidationFailure {
  code: string;
  path?: string;
  message: string;
}

export interface StartupStatus {
  phase: StartupPhase;
  vault_root?: string;
  vault_id?: string;
  validation_failures: ValidationFailure[];
}

export interface VaultUnlockResult {
  success: boolean;
  vault_id: string;
  error: string;
}

// Windows-sealed unlock + local recovery ladder (2026-11-05, owner ask:
// smooth open, automatic lock, easy local reset).
export interface WindowsUnlockStatus {
  session_seal: boolean;
  recovery_seal: boolean;
}

export interface RecoveryStatus {
  recovery_enabled: boolean;
  windows_reset_available: boolean;
}

export interface RecoveryEnrollResult {
  success: boolean;
  phrase: string[];
  windows_reset_sealed: boolean;
  error: string;
}

export interface VaultSetupResult {
  success: boolean;
  vault_id: string;
  recovery_key: string;
  error: string;
}


export interface VaultStatus {
  is_connected: boolean;
  is_unlocked: boolean;
  vault_id: string;
  profile_name: string;
  used_space_gb: number;
  total_space_gb: number;
}

export interface ModelInfo {
  name: string;
  model_type: string;
  quantization: string;
  /** True when the file is a user-supplied model, not package-manifest listed. */
  user_provided?: boolean;
  file_size_gb: number;
  context_length: number;
  /** True when context_length was read from the artifact's GGUF metadata
   * (the model's actual trained context); false = conservative default. */
  context_verified: boolean;
  available: boolean;
  path: string;
  mmproj_path?: string;
  /** Adjacent, parseable projector candidates; compatibility is not implied. */
  mmproj_candidates?: string[];
  /** Honest capability labels from the artifact's GGUF metadata (owner
   * directive 2026-10-22: the Model Manager states what each model is
   * for). tool_capable = the model's own chat template carries a tool
   * protocol; false means browser/files/agent lanes do NOT work on it
   * (gemma-3-27b). moe = experts run on CPU, so long prompts take longer
   * to start. null = unreadable/unverified. */
  tool_capable?: boolean | null;
  moe?: boolean | null;
  /** Metadata-derived role; unknown stays unknown instead of being guessed. */
  artifact_role?: 'chat_candidate' | 'embedding_or_ranking' | 'projector' | 'unknown' | string;
}

/** Universal-adaptive context derivation (gguf_meta.rs): what the server
 * launcher will grant and why, for any requested size. */
export interface ContextBudget {
  native_context: number | null;
  granted_context: number;
  reasons: string[];
  kv_estimate_bytes: number | null;
}

export interface ModelConfig {
  model_path: string;
  context_size: number;
  batch_size: number;
  threads: number;
  gpu_layers: number;
  temperature: number;
  top_p: number;
  top_k: number;
  repeat_penalty: number;
  max_tokens: number;
  mmproj_path?: string;
  // Host-adaptive KV-cache controls (all optional — older configs without
  // them still deserialize on the Rust side via #[serde(default)]).
  cache_type_k?: string;
  cache_type_v?: string;
  flash_attention?: boolean;
  // AutoLearn LoRA is an explicit digest-bound sidecar. Old saved configs
  // omit these optional fields and continue to load the plain base model.
  lora_adapter_path?: string | null;
  lora_adapter_sha256?: string | null;
  lora_base_sha256?: string | null;
}

export interface ModelCacheStatus {
  staged: boolean;
  cached_path: string | null;
  size_bytes: number | null;
  sha256: string;
}

/** One completed model start (llama.rs StartReport): publication is gated on
 * the inference smoke passing, so any report here describes a running server. */
export interface StartReport {
  requested_model_path: string;
  requested_context: number;
  requested_cache_type_k: string | null;
  requested_cache_type_v: string | null;
  started_model_path: string;
  started_context: number;
  started_config: ModelConfig;
  fallback: boolean;
  note: string;
  reasons: string[];
}

/// One persisted conversation turn, decrypted from the vault's MESSAGE
/// records — oldest first, ready to splice into the chat history.
export interface ChatMemoryTurn {
  kind: 'chat_turn';
  schema: number;
  session_id: string;
  user_message: string;
  assistant_message: string;
  timestamp: string;
}

/// One semantic recall hit: the turn content plus its cosine score.
export type SavedExchange = Pick<ChatMemoryTurn, 'timestamp' | 'session_id' | 'user_message' | 'assistant_message'> & { id: string };

export interface SemanticRecallItem {
  turn: ChatMemoryTurn;
  score: number;
}

/// One persisted chat thread (sidebar list under Chat). `id` equals every
/// turn's `session_id` in that thread; `updated_at` is the list order key.
export interface ChatThreadMeta {
  id: string;
  title: string;
  preview: string;
  created_at: string;
  updated_at: string;
}

/// One additional folder the user granted the agent (P7). `exists` is false
/// when the folder no longer exists — the grant is displayed but not
/// honored until the folder returns.
export interface GrantedFolderInfo {
  root: string;
  granted_at_ms: number;
  exists: boolean;
}

/// The agent's effective file-surface as Settings shows it: the workspace
/// root (granted or default) plus every additional granted folder.
export interface AgentWorkspaceInfo {
  effective_root: string;
  user_granted: string | null;
  default_root: string;
  folders: GrantedFolderInfo[];
}

/// One live in-chat folder-grant approval card: the agent hit a path
/// outside every granted folder; `proposed_folder` is what the human is
/// asked to grant.
export interface PendingGrantInfo {
  request_id: number;
  path: string;
  proposed_folder: string;
  created_at_ms: number;
}

export type Content = string | ContentPart[];

export interface ContentPart {
  type: 'text' | 'image_url';
  text?: string;
  image_url?: { url: string };
}

export interface ConversationTurn {
  role: 'user' | 'assistant' | 'tool';
  content: Content;
  tool_calls?: ToolCallResult[];
  tool_call_id?: string;
}

export interface ToolCallResult {
  id: string;
  name: string;
  arguments: Record<string, unknown>;
}

export type AccelerationBackend = 'CUDA' | 'METAL' | 'VULKAN' | 'CPU';
export type SecurityLevel = 'STANDARD' | 'RELAXED' | 'OFF';
export type ModelStatus = 'NOT_LOADED' | 'LOADING' | 'LOADED' | 'GENERATING' | 'ERROR';
export type FeatureStatus =
  | 'VERIFIED_WORKING'
  | 'BUILDS_NOT_RUNTIME_TESTED'
  | 'IMPLEMENTED_NOT_TESTED'
  | 'PARTIALLY_IMPLEMENTED'
  | 'NOT_IMPLEMENTED'
  | 'BLOCKED_BY_ENVIRONMENT'
  | 'FAILED';

export interface RecordingBookmark {
  timestamp_seconds: number;
  label: string | null;
}

export interface RecordingOutcome {
  privacy_level: string;
  samples_captured: number;
  persisted_audio: boolean;
  persisted_transcript: boolean;
  persisted_summary: boolean;
  retention_verified: boolean;
  temp_audio_deletion_confirmed: boolean | null;
  warnings: string[];
  user_message: string;
}

export interface RecordingSession {
  id: string;
  title: string;
  state: 'IDLE' | 'RECORDING' | 'PAUSED' | 'PROCESSING' | 'STOPPED' | 'ERROR';
  recording_type: string;
  privacy_level: string;
  started_at: string | null;
  stopped_at: string | null;
  duration_seconds: number;
  bookmarks: RecordingBookmark[];
  source_platform: string;
  source_device_id: string;
  audio_path: string | null;
  transcript_path: string | null;
  summary_path: string | null;
  sample_rate: number;
  channels: number;
  outcome: RecordingOutcome | null;
}

export interface DocumentMetadata {
  id: string;
  title: string;
  document_type: string;
  file_path: string;
  file_size_bytes: number;
  created_at: string;
  modified_at: string;
  source_platform: string;
  tags: string[];
  page_count: number | null;
  word_count: number | null;
}

export interface AccessibilityStatus {
  screen_reader_detected: boolean;
  high_contrast: boolean;
  reduced_motion: boolean;
  font_scale: number;
  screen_reader_name: string;
}

export interface OcrResult {
  text: string;
  confidence: number | null;
  language: string;
  processing_time_ms: number;
}

export interface BlindViewResult {
  description: string;
  objects: DetectedObject[];
  confidence: number | null;
}

export interface DetectedObject {
  label: string;
  confidence: number;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface AgentStep {
  type: 'Thinking' | 'ToolCall' | 'ToolResult' | 'InvalidToolCall' | 'SafetyBlock' | 'FinalResponse';
  tool?: string;
  args?: Record<string, unknown>;
  result?: string;
  reason?: string;
  text?: string;
  confidence?: number | null;
  approved?: boolean;
}

export interface AgentResult {
  final_text: string;
  steps: AgentStep[];
  iterations: number;
  /** Set when the oldest conversation turns had to be dropped to fit the
   *  granted context window — rendered by ChatView so trimming is visible. */
  context_note?: string | null;
}

// Unified Harness text plane (production path). The legacy agent_chat remains
// as an explicit rollback until on-device acceptance proves parity. Harness
// returns a deterministic route + step/tool counts; the canonical chat history
// stays in UNOONE MESSAGE records (passed in as read-only context, not
// duplicated into Harness memory).
export class ProviderBlockedError extends Error {}

export interface HarnessChatResult {
  session_id: string;
  route: string;
  route_reason: string;
  output: string;
  steps: number;
  tool_calls: number;
  event_count: number;
  elapsed_ms: number;
  model_id: string;
  reported_cloud_tokens?: [number | null, number | null];
  reported_cloud_usage?: [number | null, number | null, number | null, number | null];
  return_receipt?: string | null;
  memory_namespace: string;
  personal_binding?: { agent_id: string; person_id: string; replica_id: string; persona_revision: number; ledger_revision: number } | null;
  /** Set when the oldest turns were omitted to fit the granted context
   *  window — shown as a visible note on the reply, never silent. */
  context_note?: string | null;
}

// InBharat Audio adapter status. production_ready is true only when the real
// audio.cpp CLI passes its hash-bound readiness + acceptance gate (including a
// runtime-probed inference_ready — never compile-time truth); otherwise the
// legacy Whisper/Piper voice path is retained. streaming_class states the
// honest semantics: "buffered-final" means one result per complete utterance,
// never stateful streaming.
export interface BharatAudioStatus {
  configured: boolean;
  enabled: boolean;
  production_ready: boolean;
  reason: string;
  upstream_commit: string | null;
  asr_family: string | null;
  tts_family: string | null;
  inference_ready: boolean;
  streaming_class: string;
}

export interface VoiceStatus {
  stt: string;
  tts: string;
  language: string;
}

export interface AppSettings {
  security_level: string;
  auto_lock_minutes: number;
  model_name: string;
  temperature: number;
  max_tokens: number;
  context_size: number;
  gpu_layers: number;
}

export interface AccessibilitySettingsInput {
  high_contrast: boolean;
  reduced_motion: boolean;
  font_scale: number;
  stt_language: string;
  tts_language: string;
}

export interface VaultDomainCounts {
  memories: number;
  chats: number;
  recordings: number;
  documents: number;
  settings: number;
  audit: number;
}

export interface DesktopCapabilityProfile {
  vault: FeatureStatus;
  recording: FeatureStatus;
  browser: FeatureStatus;
  vision: FeatureStatus;
  voice: FeatureStatus;
  model: FeatureStatus;
  agent: FeatureStatus;
  documents: FeatureStatus;
  security: FeatureStatus;
  hardware: FeatureStatus;
  accessibility: FeatureStatus;
  usb: FeatureStatus;
  generated_at_utc: string;
  notes: string[];
}

// How the browser lane's web session persists: all browser-lane windows
// share the host's WebView2 user-data profile, so cookies and logins
// survive app restarts on this machine. The profile is host-local, not
// vault-encrypted; ClearSession clears page-scoped storage only.
export interface BrowserSessionPersistence {
  profile: string;
  vault_encrypted: boolean;
  survives_app_restart: boolean;
  clear_session_clears: string;
}

export interface BrowserSessionStatus {
  active: boolean;
  window_label: string | null;
  current_url: string | null;
  current_title: string | null;
  window_alive?: boolean;
  persistence: BrowserSessionPersistence;
}

// Typed browser actions. There is deliberately NO ExecuteScript variant:
// arbitrary model-generated script execution was a defect, not a feature.
export type BrowserAction =
  | { type: 'Navigate'; url: string }
  | { type: 'Back' }
  | { type: 'Forward' }
  | { type: 'Reload' }
  | { type: 'ExtractPageText' }
  | { type: 'ExtractElementText'; selector: string }
  | { type: 'Click'; selector: string }
  | { type: 'Type'; selector: string; text: string }
  | { type: 'FillForm'; fields: Array<{ selector: string; value: string }> }
  | { type: 'Scroll'; direction: 'Up' | 'Down'; amount: number }
  | { type: 'Wait'; milliseconds: number }
  | { type: 'GetPageInfo' }
  | { type: 'Screenshot' }
  | { type: 'Close' }
  | { type: 'ClearSession' };

export interface BrowserActionResult {
  success: boolean;
  verified: boolean;
  data: unknown;
  error: string | null;
  user_message: string;
  current_url: string | null;
  current_title: string | null;
  screenshot_path: string | null;
  screenshot_sha256: string | null;
}

// Tauri invoke — works in Tauri runtime only
//
// Tauri 2 maps JS argument keys to Rust parameters using camelCase by
// default: a Rust parameter `vault_root` must be sent as `vaultRoot`.
// The desktop API surface historically used snake_case keys, which made
// every command with a multi-word argument fail at runtime with
// "missing required key". Convert top-level keys once, here, so all
// call sites keep their snake_case shape and match the Rust side.
function snakeToCamelKey(key: string): string {
  return key.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase());
}

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const converted = args
    ? Object.fromEntries(Object.entries(args).map(([k, v]) => [snakeToCamelKey(k), v]))
    : args;
  return tauriInvoke<T>(command, converted);
}

export interface PersonalTask {
  spec: { task_id: string; goal: string; deadline_ms: number; user_visible_policy: string; expected_postcondition: string; origin_replica_id: string };
  events: { event_id: string; operation_id: string; predecessor_event_id: string | null; transition: string; step: number; evidence_ref: string | null }[];
  draft: string; snooze_until_ms: number | null; deleted: boolean; status: string; execute_on_hydration: false; owner_replica_id?: string | null; owner_epoch?: number; remote_claims?: unknown[];
}
export interface PersonalAgentView {
  revision: number; replica_id: string;
  agent: { agent_id: string; person_id: string; display_name: string; profile_revision: number; conversation_refs: string[] };
  persona: { revision: number; deleted: boolean; preferences: { key: string; value: string; status: string; provenance: { source: string; actor_id: string; replica_id: string } }[]; provenance: { source: string; actor_id: string; replica_id: string } };
  tasks: PersonalTask[]; pending_mutations: number; sync_status: string; conflicts?: string[]; archived_mutations?: number;
}
export interface PersonalRequest {
  operation_id: string; expected_revision: number; expected_replica_id: string;
  action: 'PERSONA' | 'CLEAR_PERSONA' | 'CREATE' | 'EDIT' | 'ACCEPT' | 'SNOOZE' | 'CANCEL' | 'DELETE';
  task_id: string | null; text: string; draft: string; snooze_until_ms: number | null;
}

// Integrated background assistant (milestone §§2–6). Payloads serialize
// snake_case from the Rust structs in src-tauri/src/assistant.rs.
export interface AssistantEvidence {
  source: string;
  source_id: string | null;
  snippet: string;
  at: string;
}
export type AssistantCategory = 'important' | 'call' | 'reply' | 'deadline';
export type AssistantTaskState = 'task' | 'done' | 'cancelled' | 'snoozed';
export interface AssistantTask {
  kind: string;
  schema: number;
  id: string;
  state: AssistantTaskState;
  category: AssistantCategory;
  title: string;
  detail: string | null;
  why: string | null;
  requested_by: 'user' | 'assistant';
  origin: string;
  due: string | null;
  due_kind: 'synced' | 'local_reminder' | 'proposed' | null;
  snooze_until: string | null;
  person: { name: string; contact: string | null } | null;
  evidence: AssistantEvidence[];
  alerted_at: string | null;
  created_at: string;
  updated_at: string;
}
export type AssistantDueKind = NonNullable<AssistantTask['due_kind']>;
export interface AssistantStatus {
  enabled: boolean;
  paused: boolean;
  vault_unlocked: boolean;
  model_status: string;
  chat_runs_active: number;
  quiet_hours_active: boolean;
  connected_email: boolean;
  connected_calendar: boolean;
  /** Registered website connections currently reporting connected. */
  connected_web?: number;
  last_sweep: string | null;
  last_note: string | null;
  sweeps: number;
  notes: string[];
  /** Items the hourly alert cap is HOLDING (only visible in the panel); serde default 0. */
  suppressed_alerts?: number;
  /** P1 Daily Review: the owner's scheduled review hour ("HH:MM"; absent = default 07:00, null = off). */
  review_hour?: string | null;
}

/** P1 Daily Review (daily_review.rs) — one card entry: a real item or a lane's honest state. */
export interface AssistantReviewItem {
  section: 'email' | 'calendar' | 'whatsapp' | 'parked' | 'reminder';
  title: string;
  evidence: string;
}

/** The day's PREPARE-ONLY review card (lives in the encrypted runtime record). */
export interface AssistantReviewCard {
  kind: string;
  schema: number;
  composed_at: string;
  review_date: string;
  items: AssistantReviewItem[];
  deferred: string[];
}

/** P2 personalization (2026-11-13): one owner-confirmed fact. */
export interface OwnerProfileFact {
  fact_id: string;
  text: string;
  confirmed_by: string;
  confirmed_at: string;
  updated_at: string;
}

/** One captured/edited sentence of the owner's writing style. */
export interface OwnerStyleSample {
  sample_id: string;
  text: string;
  recorded_at: string;
  edited: boolean;
}

/** P2: the owner's own writing-style snapshot (single vault record). */
export interface OwnerStyleSnapshot {
  kind: string;
  schema: number;
  created_at: string;
  samples: OwnerStyleSample[];
}

/** One parked goal in the chat outcome ledger (out-cards feed plan cards). */
export interface OutcomeEntry {
  id: string;
  status: string;
  goal: string;
  needs?: string | null;
  evidence?: string | null;
  conversation_id: string;
  full_access: boolean;
  created_at: string;
  resolved_at?: string | null;
}

/** P3 proactive completion (2026-11-13): one dated plan-card receipt. */
export interface PlanReceipt {
  event: string;
  at: string;
  detail: string;
}

/**
 * A parked goal prepared into an approvable plan card. Nothing executes
 * without the approval click; the exact resume message, the real access
 * lanes and every dated receipt ride on the card.
 */
export interface PlanCard {
  kind: string;
  schema: number;
  plan_id: string;
  entry_id: string;
  conversation_id: string;
  goal: string;
  declared_need: string;
  proposed_message: string;
  lanes: string[];
  receipts: PlanReceipt[];
  created_at: string;
  updated_at: string;
}

/** The real access surface a prepared plan would run with (Settings parity). */
export interface PlanWorkspace {
  effective_root?: string;
  user_granted?: string | null;
  default_root?: string;
  folders?: string[];
  error?: string;
}
export interface AssistantCounts {
  open: number;
  snoozed: number;
  total_active: number;
  next_due: string | null;
  /**
   * Items the sweep actually added this round (assistant.rs TaskCounts.added)
   * — the chat lane's inline "Noted: … · Undo" chip. Empty on panel actions.
   */
  added: { id: string; title: string }[];
}
export interface AssistantItems {
  tasks: AssistantTask[];
  counts: AssistantCounts;
}
/** Emitted with `assistant-alert` (one per item per alert window). */
export interface AssistantAlert {
  id: string;
  category: AssistantCategory;
  title: string;
  due: string | null;
  due_kind: AssistantDueKind | null;
  evidence_snippet: string | null;
}

/**
 * Emitted with `assistant-digest` (2026-10-23, phase-1 of the persistent-bot
 * ask): one connector digest per sweep with something genuinely new. Lines
 * are TITLE-CLASS only — mail is "subject — from", WhatsApp is "name —
 * redacted first words"; the full lists stay in the Assistant panel.
 */
export interface AssistantDigest {
  id: string;
  mail_count: number;
  mail_lines: string[];
  wa_count: number;
  wa_lines: string[];
  at: string;
}

/**
 * WhatsApp read-only watcher (whatsapp_bridge.rs). The assistant READS
 * inbound text messages from a QR-linked device session; there is NO send
 * path — replies stay in the owner's hands. The session snapshot lives only
 * in the encrypted vault.
 */
export interface WaStatus {
  state: 'offline' | 'connecting' | 'connecting-restore' | 'qr' | 'linked' | 'logged_out' | 'error';
  me: string | null;
  session_saved: boolean;
  node_available: boolean;
  error_note: string | null;
  /** Last inbound observation time only; message content stays in the vault. */
  last_inbound_at?: string | null;
}
export interface WaQr {
  state: string;
  /** Our sidecar-rendered SVG of the linking QR (never a third-party image). */
  qr_svg: string | null;
  error_note: string | null;
  me: string | null;
}

/** Website connections (browser-login registry) — see web_connections.rs. */
export interface WebConnection {
  id: string;
  service: string;
  display_name: string;
  canonical_url: string;
  account?: string | null;
  method: string;
  status:
    | 'opening'
    | 'waiting_for_login'
    | 'connected'
    | 'needs_verification'
    | 'reconnect_required'
    | 'disconnected'
    | 'error';
  status_note?: string | null;
  evidence: 'verified' | 'user_confirmed' | 'none';
  capabilities: string[];
  monitoring_enabled: boolean;
  created_at: string;
  last_verified?: string | null;
  last_used?: string | null;
}
export interface WebConnList {
  connections: WebConnection[];
  persistence: { persistence?: string } & Record<string, unknown>;
  watching: string[];
}
export interface WebConnResponse {
  connection: WebConnection | null;
  user_message: string;
}

// Agent registry entry (Factory Phase-1) — mirrors agent_registry.rs
// AgentSpecEntry exactly (snake_case field names, backend is source of truth).
export interface AgentRegistryEntry {
  id: string;
  name: string;
  description?: string | null;
  instructions: string;
  tools: string[];
  verify?: { path: string; contains: string[] } | null;
  created_by: string; // "user" | "agent"
  origin?: string | null;
  saved_at: string;
  tombstone: boolean;
  spawn_attempts: number;
  verify_passes: number;
  verify_failures: number;
}

/** Stage-5 plan-specific owner approval (2026-11-18) — one step of the
 * canonical plan the gate validated, as the owner must see it. */
export interface PlanApprovalStepView {
  step_id: string;
  tool_id: string;
  declared_effect: string;
  arguments_canonical: string;
  /** Stage-5.2: when set, ONE argument's value is generated AFTER approval,
   * inside this owner-approved bound — the card must disclose it, never
   * show fake prose for it. */
  content_slot?: {
    argument: string;
    max_words: number;
    max_bytes: number;
    /** Approved content floor (2026-11-21): 0 = no floor. */
    min_words: number;
    must_begin_with?: string | null;
  } | null;
}

/** An open decision window: the run holds BEFORE anything executes until
 * the owner acts. The digest is the approval's binding identity — the FE
 * only ever echoes it back; plan content always comes from the backend. */
export interface PlanApprovalPendingView {
  conversation_id: string;
  run_id: string;
  plan_digest: string;
  anchor: string;
  steps: PlanApprovalStepView[];
  created_at_ms: number;
  expires_at_ms: number;
}

export const tauriApi = {
  // Integrated background assistant
  assistantStatus: () => invoke<AssistantStatus>('assistant_status'),
  assistantListItems: () => invoke<AssistantItems>('assistant_list_items'),
  assistantSetEnabled: (enabled: boolean) => invoke<AssistantStatus>('assistant_set_enabled', { enabled }),
  assistantSetPaused: (paused: boolean) => invoke<AssistantStatus>('assistant_set_paused', { paused }),
  assistantItemComplete: (itemId: string) =>
    invoke<AssistantItems>('assistant_item_complete', { item_id: itemId }),
  assistantItemSnooze: (itemId: string, minutes: number) =>
    invoke<AssistantItems>('assistant_item_snooze', { item_id: itemId, minutes }),
  assistantItemReject: (itemId: string) =>
    invoke<AssistantItems>('assistant_item_reject', { item_id: itemId }),
  assistantAddItem: (params: { title: string; detail?: string | null; why?: string | null; category: string; due?: string | null }) =>
    invoke<AssistantItems>('assistant_add_item', {
      title: params.title,
      detail: params.detail ?? null,
      why: params.why ?? null,
      category: params.category,
      due: params.due ?? null,
    }),
  assistantDeriveNow: () => invoke<AssistantStatus>('assistant_derive_now'),
  // Windows-notification fallback toggle (brief §3): persists to the vault
  // runtime record, not just the popup-window prefs.
  assistantSetPopupEnabled: (enabled: boolean) =>
    invoke<AssistantStatus>('assistant_set_popup_enabled', { enabled }),
  // P1 Daily Review (roadmap 2026-11-13): the card read/compose/review-hour
  // surface. Prepare-only — the card carries evidence + honest deferrals; no
  // action lives behind it.
  assistantGetReviewCard: () =>
    invoke<{ card: AssistantReviewCard | null }>('assistant_get_review_card'),
  assistantRunReviewNow: () =>
    invoke<{ card: AssistantReviewCard | null }>('assistant_run_review_now'),
  assistantSetReviewHour: (review_hour: string | null) =>
    invoke<AssistantStatus>('assistant_set_review_hour', { review_hour }),
  /**
   * P2 Personalization core (roadmap 2026-11-13): owner profile facts, style
   * snapshot and the knowledge mirror round trip. All stores are single
   * encrypted vault records; every mutation is owner-initiated from the
   * panel (backend caps + redaction apply).
   */
  personalizationFactsList: () =>
    invoke<{ record_id: string | null; facts: OwnerProfileFact[] }>(
      'personalization_facts_list',
    ),
  personalizationFactUpsert: (fact_id: string | null, text: string) =>
    invoke<{ record_id: string | null; facts: OwnerProfileFact[] }>(
      'personalization_fact_upsert',
      fact_id ? { factId: fact_id, text } : { text },
    ),
  personalizationFactDelete: (fact_id: string) =>
    invoke<{ record_id: string | null; facts: OwnerProfileFact[] }>(
      'personalization_fact_delete',
      { factId: fact_id },
    ),
  personalizationStyleGet: () =>
    invoke<{ record_id: string | null; snapshot: OwnerStyleSnapshot | null }>(
      'personalization_style_get',
    ),
  personalizationStyleCapture: (overwrite: boolean) =>
    invoke<{
      captured: boolean;
      reason?: string;
      samples?: number;
      record_id: string | null;
      snapshot: OwnerStyleSnapshot | null;
    }>('personalization_style_capture', { overwrite }),
  personalizationStyleSampleEdit: (sample_id: string, text: string) =>
    invoke<{ record_id: string | null; snapshot: OwnerStyleSnapshot }>(
      'personalization_style_sample_edit',
      { sampleId: sample_id, text },
    ),
  personalizationStyleSampleDelete: (sample_id: string) =>
    invoke<{ record_id: string | null; snapshot: OwnerStyleSnapshot }>(
      'personalization_style_sample_delete',
      { sampleId: sample_id },
    ),
  knowledgeMirrorExport: (target_dir: string) =>
    invoke<{
      exported: number;
      dir: string;
      manifest: string;
      stopped_reason: string;
    }>('knowledge_mirror_export', { targetDir: target_dir }),
  knowledgeMirrorImport: (dir: string) =>
    invoke<{
      imported: number;
      duplicates: number;
      refused: string[];
      files: number;
      source_id: string;
    }>('knowledge_mirror_import', { dir }),
  // --------------------------- P3 proactive completion (2026-11-13) ----
  planCandidates: () =>
    invoke<{
      entries: OutcomeEntry[];
      plans: PlanCard[];
      workspace: PlanWorkspace;
    }>('plan_candidates'),
  planPrepare: (entry_id: string) =>
    invoke<{ plan: PlanCard }>('plan_prepare', { entryId: entry_id }),
  planRecord: (plan_id: string, event: string, detail?: string) =>
    invoke<{ plan: PlanCard }>('plan_record', {
      planId: plan_id,
      event,
      detail: detail ?? '',
    }),
  /**
   * Native Windows toast: the LAST-RESORT alert path when the in-app
   * assistant popup could not be created (backend caps + redacts the text).
   * Never a substitute for the popup — only called on popup failure.
   */
  assistantToast: (title: string, body: string) =>
    invoke<void>('assistant_toast', { title, body }),
  // WhatsApp read-only watcher: link ONCE via the QR dialog (owner scans
  // with their phone); afterwards the watcher auto-restores on every boot.
  whatsappStatus: () => invoke<WaStatus>('whatsapp_status'),
  whatsappLink: () => invoke<WaStatus>('whatsapp_link'),
  whatsappQr: () => invoke<WaQr>('whatsapp_qr'),
  whatsappUnlink: () => invoke<WaStatus>('whatsapp_unlink'),
  // Website connections (browser-login registry): open the site, and the
  // USER signs in themselves; status/evidence come back honestly.
  webConnList: () => invoke<WebConnList>('web_conn_list'),
  webConnOpen: (source: string) => invoke<WebConnResponse>('web_conn_open', { source }),
  webConnCheck: (connectionId: string) =>
    invoke<WebConnResponse>('web_conn_check', { connection_id: connectionId }),
  webConnConfirm: (connectionId: string) =>
    invoke<WebConnResponse>('web_conn_confirm', { connection_id: connectionId }),
  webConnDisconnect: (connectionId: string) =>
    invoke<{ connection: WebConnection | null; user_message: string }>('web_conn_disconnect', {
      connection_id: connectionId,
    }),
  // Per-connection signed-out watch: when on, the assistant records a
  // reconnect item and alerts you if a sign-out is observed (no browsing is
  // performed — only what the browser already shows is read).
  webConnMonitor: (connectionId: string, enabled: boolean) =>
    invoke<WebConnResponse>('web_conn_monitor', {
      connection_id: connectionId,
      enabled,
    }),
  personalAgentView: () => invoke<PersonalAgentView>('personal_agent_view'),
  personalAgentMutate: (request: PersonalRequest) => invoke<PersonalAgentView>('personal_agent_mutate', { request }),
  // Vault
  detectVault: () => invoke<VaultInfo>('detect_vault'),
  getStartupStatus: () => invoke<StartupStatus>('get_startup_status'),
  setStartupLimited: () => invoke<void>('set_startup_limited'),
  unlockVault: (password: string, vaultRoot: string) =>
    invoke<VaultUnlockResult>('unlock_vault', { password, vault_root: vaultRoot }),
  // Prototype dev bypass — only exists in binaries built with the dev-bypass cargo feature.
  setupVault: (password: string, profileName: string | null, vaultRoot: string) =>
    invoke<VaultSetupResult>('setup_vault', { password, profile_name: profileName, vault_root: vaultRoot }),
  recoverLocalVault: (recoveryPhrase: string, vaultRoot: string) => invoke<VaultUnlockResult>('recover_local_vault', { recovery_phrase: recoveryPhrase, vault_root: vaultRoot }),
  // Windows-sealed unlock: one-click / silent unlock while this Windows
  // account stays logged in; plus the Rung-2 local reset via the same seal.
  windowsUnlockStatus: (vaultRoot: string) =>
    invoke<WindowsUnlockStatus>('windows_unlock_status', { vault_root: vaultRoot }),
  consumeLaunchAutoUnlock: (vaultRoot: string) =>
    invoke<string | null>('consume_launch_auto_unlock', { vault_root: vaultRoot }),
  unlockVaultWindowsAuto: (vaultRoot: string, launchTicket: string) =>
    invoke<VaultUnlockResult>('unlock_vault_windows_auto', { vault_root: vaultRoot, launch_ticket: launchTicket }),
  unlockVaultWindows: (vaultRoot: string) =>
    invoke<VaultUnlockResult>('unlock_vault_windows', { vault_root: vaultRoot }),
  unlockVaultWindowsRecovery: (vaultRoot: string) =>
    invoke<VaultUnlockResult>('unlock_vault_windows_recovery', { vault_root: vaultRoot }),
  disableWindowsUnlock: (vaultRoot: string) =>
    invoke<void>('disable_windows_unlock', { vault_root: vaultRoot }),
  enableWindowsUnlock: (password: string) =>
    invoke<RecoveryEnrollResult>('enable_windows_unlock', { password }),
  recoveryStatus: () => invoke<RecoveryStatus>('recovery_status'),
  enrollRecovery: (password: string) =>
    invoke<RecoveryEnrollResult>('enroll_recovery', { password }),
  resumeLocalVault: (password: string) => invoke<void>('resume_local_vault', { password }),
  // Universal encrypted backup (2026-11-05): works for both storage kinds —
  // the vault_root reaches the backend only for package storage.
  backupLocalVault: (vaultRoot: string, testPassword?: string) =>
    invoke<string>('backup_local_vault', { vault_root: vaultRoot, ...(testPassword ? {test_password: testPassword} : {}) }),
  // Change password (2026-11-05): the reset ladder's last rung — the unlock
  // screen promised it, Settings now delivers it for BOTH storage kinds.
  changeVaultPassword: (vaultRoot: string, currentPassword: string, newPassword: string) =>
    invoke<void>('change_vault_password', {
      vault_root: vaultRoot,
      current_password: currentPassword,
      new_password: newPassword,
    }),
  // Manual lock: since 2026-10-22 (owner directive) locking never offloads —
  // vault/agent/recording close exactly as before and the model server stays
  // resident; it is unloaded only when the app closes completely.
  lockVault: () => invoke<void>('lock_vault'),
  // Unattended (auto) lock: vault + agent work + recording close; the loaded
  // model server deliberately survives so a re-unlock does not reload weights.
  lockVaultSoft: () => invoke<void>('lock_vault_soft'),
  getVaultStatus: () => invoke<VaultStatus>('get_vault_status'),

  // Model management
  selectDesktopModel: (vaultRoot: string) => invoke<{ model: ModelInfo; config: ModelConfig; reason: string }>('select_desktop_model', { vault_root: vaultRoot }),
  getExecutionStatus: () => invoke<{ enabled: boolean; owned_processes: number }>('get_execution_status'),
  setExecutionPermission: (enabled: boolean) => invoke<{ enabled: boolean; owned_processes: number }>('set_execution_permission', { enabled }),
  listModels: (vaultRoot: string) => invoke<ModelInfo[]>('list_models', { vault_root: vaultRoot }),
  detectAcceleration: () => invoke<AccelerationBackend[]>('detect_acceleration'),
  getModelConfig: () => invoke<ModelConfig>('get_model_config'),
  getContextBudget: (modelPath: string, requestedContext: number, cacheTypeK?: string, cacheTypeV?: string) =>
    invoke<ContextBudget>('get_context_budget', {
      model_path: modelPath,
      requested_context: requestedContext,
      cache_type_k: cacheTypeK,
      cache_type_v: cacheTypeV,
    }),
  getModelStatus: () => invoke<ModelStatus>('get_model_status'),
  // What the last successful Load Model call actually did — which tier the
  // user asked for, which tier actually runs, and the honest note when the
  // native admission fell back to a smaller tier. null before any start.
  getStartReport: () => invoke<StartReport | null>('get_start_report'),
  startModelServer: (config: ModelConfig, vaultRoot: string) =>
    invoke<number>('start_model_server', { config, vault_root: vaultRoot }),
  stopModelServer: () => invoke<void>('stop_model_server'),
  // Host-disk model cache (single-pass digest-verified staging off the USB drive)
  modelCacheStatus: (modelPath: string, vaultRoot: string) =>
    invoke<ModelCacheStatus>('model_cache_status', { model_path: modelPath, vault_root: vaultRoot }),
  stageModelCache: (modelPath: string, vaultRoot: string) =>
    invoke<ModelCacheStatus>('stage_model_cache', { model_path: modelPath, vault_root: vaultRoot }),
  checkFileExists: (path: string) => invoke<boolean>('check_file_exists', { path }),

  // Stage-5 plan-specific owner approval (2026-11-18): the open decision
  // window a plan-gate run holds (rehydration/reconciliation, read-only) and
  // the explicit-decision command. The backend verifies the digest against
  // ITS OWN pending state — the FE never supplies plan content, only the
  // digest it was shown plus the owner's click — so nothing the UI renders
  // can release a plan the gate did not validate.
  planApprovalPending: () =>
    invoke<{ pending: PlanApprovalPendingView[] }>('plan_approval_pending'),
  planApprovalDecide: (conversationId: string, planDigest: string, approved: boolean) =>
    invoke<{ decided: boolean; approved: boolean; view: PlanApprovalPendingView }>(
      'plan_approval_decide',
      // Tauri camelCase convention (Rust side takes snake_case params).
      { conversationId, planDigest, approved },
    ),

  // Persistent conversation memory — chat turns live in the encrypted
  // vault (MESSAGE records) and are recalled at session start.
  chooseLocalOnly: () => invoke<string>('choose_local_only'),
  chatSaveToken: () => invoke<string>('chat_save_token'),
  saveChatTurn: (sessionId: string, userMessage: string, assistantMessage: string, saveToken: string) =>
    invoke<string>('save_chat_turn', {
      saveToken,
      session_id: sessionId,
      user_message: userMessage,
      assistant_message: assistantMessage,
    }),
  browseChats: (query: string, before: string | null) =>
    invoke<{ turns: SavedExchange[]; more: boolean }>('recall_chat_memory', {
      limit: 25, browse: { query, before },
    }),
  recallChatMemory: (limit = 30) =>
    invoke<{ turns: ChatMemoryTurn[] }>('recall_chat_memory', { limit }),
  // Semantic recall over the encrypted turn-embedding lane (permanent,
  // model-independent). service_up=false degrades to lexical — never an error.
  recallSemanticTurns: (query: string, k = 6) =>
    invoke<{ turns: SemanticRecallItem[]; service_up: boolean; hits_above_threshold: number }>(
      'recall_semantic_turns',
      { query, k },
    ),

  // Persisted chat threads — CONVERSATION records whose id IS the turns'
  // session_id; the sidebar renders the list under Chat. Requires unlocked vault.
  chatListThreads: (limit = 50) =>
    invoke<{ threads: ChatThreadMeta[] }>('chat_list_threads', { limit }),
  chatRecallThread: (threadId: string, limit = 200) =>
    invoke<{ turns: ChatMemoryTurn[] }>('chat_recall_thread', { thread_id: threadId, limit }),
  chatDeleteThread: (threadId: string) =>
    invoke<{ deleted_turns: number }>('chat_delete_thread', { thread_id: threadId }),

  // Safety guard
  getSecurityLevel: () => invoke<SecurityLevel>('get_security_level'),
  setSecurityLevel: (level: SecurityLevel) => invoke<string>('set_security_level', { level }),

  // Recording
  startRecording: (recordingType: string, privacyLevel: string, vaultRoot: string, language?: string) =>
    invoke<RecordingSession>('start_recording', { recording_type: recordingType, privacy_level: privacyLevel, vault_root: vaultRoot, language }),
  pauseRecording: () => invoke<RecordingSession>('pause_recording'),
  resumeRecording: () => invoke<RecordingSession>('resume_recording'),
  stopRecording: () => invoke<RecordingSession>('stop_recording'),
  cancelRecording: () => invoke<RecordingSession>('cancel_recording'),
  addBookmark: (label: string | null) => invoke<RecordingSession>('add_bookmark', { label }),

  // Documents
  listDocuments: (vaultRoot: string) => invoke<DocumentMetadata[]>('list_documents', { vault_root: vaultRoot }),
  parseAttachedDocument: (filename: string, dataBase64: string) =>
    invoke<{ kind: string; text: string; truncated: boolean }>('parse_attached_document', { filename, data_base64: dataBase64 }),
  searchMemories: (query: { query: string; memory_types: string[]; limit: number; min_relevance: number }, vaultRoot: string) =>
    invoke<Array<{ id: string; memory_type: string; title: string; preview: string; relevance: number; created_at: string }>>('search_memories', { query, vault_root: vaultRoot }),

  // Accessibility (vision/OCR via local model)
  getAccessibilityStatus: () => invoke<AccessibilityStatus>('get_accessibility_status'),
  performOcr: (imagePath: string, ocrLanguage?: string) => invoke<OcrResult>('perform_ocr', { image_path: imagePath, ocr_language: ocrLanguage ?? null }),
  describeImage: (imagePath: string, mode?: string) =>
    invoke<BlindViewResult>('describe_image', { image_path: imagePath, mode: mode ?? null }),
  saveVisionSnapshot: (dataUrl: string) =>
    invoke<string>('save_vision_snapshot', { data_url: dataUrl }),
  captureScreenSnapshot: () => invoke<string>('capture_screen_snapshot'),
  getWorkspaceRoot: () => invoke<string>('get_workspace_root'),

  // P7 — user-granted agent workspace root + additional granted folders.
  // The agent builds and stores files at the effective root (full access
  // only); `setAgentWorkspaceRoot` grants a new root (must be an existing
  // host folder, never inside the encrypted drive package) or, with null,
  // revokes the grant and returns to the default. `addAgentFolder` /
  // `removeAgentFolder` manage the additional granted folders the agent's
  // fs tools can reach by absolute path. Every grant/revocation is audited
  // in the vault.
  getAgentWorkspaceInfo: () => invoke<AgentWorkspaceInfo>('get_agent_workspace_info'),
  setAgentWorkspaceRoot: (root: string | null) =>
    invoke<AgentWorkspaceInfo>('set_agent_workspace_root', { root }),
  addAgentFolder: (path: string) => invoke<AgentWorkspaceInfo>('add_agent_folder', { path }),
  removeAgentFolder: (path: string) =>
    invoke<AgentWorkspaceInfo>('remove_agent_folder', { path }),

  // In-chat folder-grant approval (2026-10-03): when the agent's tools hit
  // a denied folder, the backend shows an approval card
  // (`unoone:folder-grant-request`). These answer it — the grant itself
  // (validations, store write, vault audit) runs in the backend on the
  // tool thread, exactly like the Settings lane — and re-sync the live
  // cards (e.g. after a view switch).
  agentPendingFolderGrants: () => invoke<PendingGrantInfo[]>('agent_pending_folder_grants'),
  agentRespondFolderGrant: (requestId: number, approved: boolean) =>
    invoke<void>('agent_respond_folder_grant', {
      request_id: requestId,
      approved,
    }),

  // Live website preview (web.preview). The window itself is created by the
  // frontend (previewWindow.ts); these drive the backend's bounded mirror:
  // `previewPoll` is the ~1.5s heartbeat that re-stages + reloads the
  // preview when the site's files change (no web server anywhere),
  // `previewStop` closes the window and clears the mirror, and
  // `previewFocus` focuses (or re-opens) the window — the chat affordance.
  previewPoll: () => invoke<{ active: boolean }>('preview_poll'),
  previewStop: () => invoke<boolean>('preview_stop'),
  previewFocus: () => invoke<boolean>('preview_focus'),

  // Security

  // Vault state (D7 additions)
  vaultReadRecord: (recordId: string) => invoke<string>('vault_read_record', { record_id: recordId }),

  // Agent loop (D2) — retained as an explicit rollback path. The production
  // text plane is harnessChat below; agentChat is only used if the Harness
  // bridge is unavailable on this build.
  agentChat: (message: string, conversationHistory: ConversationTurn[]) =>
    invoke<AgentResult>('agent_chat', { message, conversation_history: conversationHistory }),
  // Unified Harness text plane (production). Routes L0/L1/L2/L3 deterministically
  // and runs the single agent loop against the verified 127.0.0.1 llama-server.
  // allowWorkspaceGoal = full access: explicit L3 agentic execution with the
  // fenced host-workspace file tools, the allowlisted direct-argv command
  // broker and the model-driven browser lane — every call still audited and
  // budgeted. false keeps the read-only vault chat lane.
  harnessChat: (
    message: string,
    conversationHistory: ConversationTurn[],
    conversationId: string | null,
    allowWorkspaceGoal: boolean,
    images?: string[] | null,
    personalMode = false,
    personalTask?: { task_id: string; expected_revision: number } | null,
    personalUserMessage?: string | null,
    fileBlocks?: string[],
    preview?: { values:boolean; fields:boolean; sharedTabs?:readonly {tab:number;grant:number}[] },
    fileTurn?: [string,string,number],
    chatStopTicket?: string,
    historyOnly = false,
    taskId?: string | null,
  ) =>
    invoke<HarnessChatResult>('harness_chat', {
      ...(historyOnly ? { historyOnly: true } : {}),
      ...(taskId ? { task_id: taskId } : {}),
      ...(chatStopTicket ? { chatStopTicket } : {}),
      ...(fileTurn ? {fileTurn} : {}),
      ...(!personalMode && preference('language') !== 'auto' ? {replyLanguage:preference('language')} : {}),
      message,
      conversation_history: conversationHistory,
      conversation_id: conversationId,
      allow_workspace_goal: allowWorkspaceGoal,
      images: images ?? null,
      personal_mode: personalMode,
      personal_task: personalTask ?? null,
      personal_user_message: personalUserMessage ?? null,
      ...(fileBlocks?.length ? { file_blocks: fileBlocks } : {}),
      ...(preview?.sharedTabs?.length ? {sharedTabs:preview.sharedTabs} : {}),
      ...(allowWorkspaceGoal && !personalMode && !fileBlocks?.length && !images?.length && preview?.values ? {valueAssist:true}:{}),
      ...(allowWorkspaceGoal && !personalMode && !fileBlocks?.length && !images?.length && preview?.fields ? {fieldAssist:true}:{}),
    }).then(result => {
      if (result.route_reason === 'provider_blocked') throw new ProviderBlockedError(result.output);
      return result;
    }),
  // Stop control: cancels the in-flight run for this conversation. The run
  // unwinds at the next loop step boundary and returns a cancellation error
  // the chat renders as an honest "stopped by you" state. true = a live run
  // was cancelled by this call; false = nothing was running (idempotent).
  harnessPrepareChat: (conversationId: string) =>
    invoke<string>('harness_prepare_chat', { conversation_id: conversationId }),
  harnessStopRun: (conversationId: string, chatStopTicket?: string) =>
    invoke<boolean>('harness_stop_run', { conversation_id: conversationId, ...(chatStopTicket ? { chatStopTicket } : {}) }),
  checkModelHealth: () => invoke<Record<string, unknown>>('check_model_health'),

  // Speech-recognition coverage: the shared provider table's answer for the
  // PRIMARY ASR provider — the same truth the recorder routes by (the FE
  // never re-encodes a provider's language set as a constant). An
  // uncovered/uncanonicalizable language comes back false and the mic runs
  // in `auto`; a probe failure degrades to `auto` too (never fails the mic).
  speechAsrServes: (language: string) => invoke<boolean>('speech_asr_serves', { language }),

  // Voice module (D4)
  getVoiceStatus: (vaultRoot: string, language: string) => invoke<VoiceStatus>('get_voice_status', { vault_root: vaultRoot, language }),
  transcribeAudio: (audioPath: string, vaultRoot: string, language: string) =>
    invoke<{ text: string; language: string; confidence: number | null; status: string }>('transcribe_audio', { audio_path: audioPath, vault_root: vaultRoot, language }),
  synthesizeSpeech: (text: string, vaultRoot: string, language: string) =>
    invoke<{ audio_path: string | null; duration_seconds: number | null; sample_rate: number; status: string; error: string | null }>('synthesize_speech', { text, vault_root: vaultRoot, language }),
  // Spoken-audio playback goes through this audited command + a Blob URL:
  // the asset protocol cannot statically scope a removable-drive vault path,
  // so convertFileSrc on TTS output 403s ("Unable to play media").
  spokenAudioBlobUrl: async (path: string, vaultRoot: string): Promise<string> => {
    const bytes = await invoke<number[]>('read_spoken_audio', { path, vault_root: vaultRoot });
    const buf = new Uint8Array(bytes);
    return URL.createObjectURL(new Blob([buf], { type: 'audio/wav' }));
  },

  // Browser workspace — the backend executes actions against the real webview
  // window and reports what actually happened (verified only when the page
  // returned a real success payload). The frontend owns window creation; the
  // session bind carries no config (the old BrowserConfig was dead code).
  startBrowserSession: (windowLabel: string) =>
    invoke<BrowserActionResult>('browser_start_session', { window_label: windowLabel }),
  stopBrowserSession: () => invoke<BrowserActionResult>('browser_stop_session'),
  browserSessionStatus: () => invoke<BrowserSessionStatus>('browser_session_status'),
  executeBrowserAction: (action: BrowserAction, confirmed = false) =>
    invoke<BrowserActionResult>('browser_execute', { action, confirmed }),
  getBrowserBridgeScript: () => invoke<string>('get_browser_bridge_script'),
  browserEval: (windowLabel: string, script: string) =>
    invoke<string>('browser_eval', { window_label: windowLabel, script }),

  // Settings and configuration
  getVersion: () => invoke<string>('get_version'),
  setSettings: (settings: AppSettings, vaultRoot: string) => invoke<string>('set_settings', { settings, vault_root: vaultRoot }),
  getSettings: (vaultRoot: string) => invoke<AppSettings>('get_settings', { vault_root: vaultRoot }),
  setAccessibilityStatus: (settings: AccessibilitySettingsInput, vaultRoot: string) =>
    invoke<string>('set_accessibility_status', { settings, vault_root: vaultRoot }),
  getAccessibilitySettings: (vaultRoot: string) => invoke<AccessibilitySettingsInput>('get_accessibility_settings', { vault_root: vaultRoot }),
  getVaultDomainCounts: (vaultRoot: string) => invoke<VaultDomainCounts>('get_vault_domain_counts', { vault_root: vaultRoot }),

  // Unified capability profile
  getDesktopCapabilityProfile: () => invoke<DesktopCapabilityProfile>('get_desktop_capability_profile'),

  // Agent registry (Factory Phase-1): persistent vault-bound named agents.
  // Mirrors agent_registry.rs — entries are returned as raw JSON Values so
  // the UI renders exactly what the vault stores, no copy drift.
  agentRegistryList: () => invoke<AgentRegistryEntry[]>('agent_registry_list'),
  agentRegistrySave: (req: {
    name: string; description?: string | null; instructions: string;
    tools?: string[] | null; verify?: { path: string; contains: string[] } | null;
    created_by: 'user' | 'agent'; origin?: string | null;
  }) =>
    invoke<AgentRegistryEntry>('agent_registry_save', {
      name: req.name,
      description: req.description ?? null,
      instructions: req.instructions,
      tools: req.tools ?? null,
      verify: req.verify ?? null,
      created_by: req.created_by,
      origin: req.origin ?? null,
    }),
  agentRegistryRemove: (target: string) => invoke<boolean>('agent_registry_remove', { target }),

  // Utility: convert a filesystem path to a webview-loadable URL.
  // Backend commands return canonicalized Windows paths carrying the `\\?\`
  // long-path prefix; the asset protocol cannot resolve that form
  // (live-caught 2026-09-12: every spoken reply failed playback with
  // MEDIA_ERR_SRC_NOT_SUPPORTED), so strip it before converting.
  convertFileSrc: (path: string) => convertFileSrc(path.replace(/^\\\\\?\\/, '')),
};
