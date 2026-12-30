#![allow(dead_code)]
// Integrated background assistant — the parked "ADDITIONAL REQUIREMENTS —
// INTEGRATED BACKGROUND ASSISTANT" brief, stage 1 (backend).
//
// What this module is:
//   * Record schemas persisted in the EXISTING encrypted vault (no second
//     store, no plaintext: RecordType::Task for task records,
//     RecordType::ActionItem for person records, RecordType::ContextSnapshot
//     for one runtime record holding sync cursors / retry counters /
//     prefs). Chat summaries are evidence fields inside the structured
//     records — the records are authoritative (brief §5).
//   * A background worker (one tokio task per desktop boot) that sweeps on
//     (a) wake events (a chat turn saved, a manual refresh) and (b) a 90 s
//     reminder tick. Every sweep is GATED; interactive chat always wins:
//     enabled && !paused && vault unlocked && model not busy
//     (HarnessRunRegistry active_count() == 0) — otherwise the AI step of
//     that sweep is SKIPPED and the panel shows why. The worker NEVER
//     triggers a model load and never runs a second model: it only ever
//     talks to the already-resident llama-server via its HTTP port; a model
//     load stays strictly in the user's hands (Model page).
//   * Real background processing WITHOUT chat prompts (brief §4): bounded
//     cadence, incremental cursors per source (durable in the runtime
//     record — a sweep resumes after restart / model change where it
//     stopped), bounded inference (one turn per sweep, ≤512 tokens, prompt
//     < 4 KiB, no tool registration), retries recorded honestly.
//   * Two lanes of derivation, both evidence-grounded (brief §6):
//       - keyphrase lane: tight deterministic patterns over new chat turns,
//         always on, zero inference (the honest fallback when the model is
//         busy / absent / not loaded);
//       - model lane: ONE bounded refinement turn combining the pending
//         chat-turn tail + unread email subjects, tagged [T1]/[E1] so every
//         item points at the exact source record it came from.
//     Deterministic calendar sync (connector read → deadline items) needs
//     no inference and runs at the connector's bounded cadence.
//   * Honest execution claims (brief §7): nothing here "executes" anything —
//     the assistant only READS vault records / connector data and PROPOSES
//     task records with evidence. Chat-history presence alone elevates
//     nothing: every derived item must carry a quote from the source record
//     it points at.
//
// What this module deliberately does NOT do (brief §8 / scope):
//   * no writes to any inbox/calendar, no messages, no calls — connector
//     traffic is READ-only (search/message/events), exactly like the
//     Sources panel's read routes;
//   * no prompts containing credentials (tokens stay inside the provider
//     lane and are used only by the existing provider adapters);
//   * no content rendering while the vault is locked — records are
//     unreadable pre-unlock, so locked = the assistant is honestly paused;
//   * no scheduler for model loads, no tray, no UI (stages 2–4 wire those).

use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tauri::{AppHandle, Emitter, Manager};
use unoone_vault_core::{Record, RecordType, Vault};

use crate::chat_memory::{ChatTurn, CHAT_TURN_KIND};
use crate::documents;
use crate::documents::RecordFileEntry;
use crate::learning_preferences;
use crate::llama::{model_lane_status, ModelManagerState};
use crate::owner_identity;
use chrono::{TimeZone, Timelike};
use inbharat_harness_core::{
    Capability, CapabilitySet, ConfirmationMode, Determinism, ErrorCode, ExecutionLevel, Failure,
    FailureClass, HarnessResult, SideEffect, Tool, ToolArguments, ToolContext, ToolManifest,
    ToolOutput, Value,
};
use std::time::Duration;
use unoone_personal_provider_adapters::{self as adapters, google::Google, oauth, store};

// ---------------------------------------------------------------------------
// Content schemas (brief §5 — tolerant readers, older parseable schemas pass)
// ---------------------------------------------------------------------------

pub const ASSISTANT_TASK_KIND: &str = "assistant_task";
pub const ASSISTANT_TASK_SCHEMA: u32 = 1;
pub const ASSISTANT_RUNTIME_KIND: &str = "assistant_runtime_state";
pub const ASSISTANT_RUNTIME_SCHEMA: u32 = 1;

/// Sweep cadence (seconds) for the reminder tick. Never a hot poller: the
/// worker sleeps this long or until the next wake event.
pub const ASSISTANT_SWEEP_INTERVAL_SECS: u64 = 90;
/// Bounded inference caps (house personal-mode budget).
pub const MAX_TOKENS: u32 = 512;
pub const MAX_PROMPT_TURNS: usize = 6;
pub const MAX_NEW_TASKS_PER_SWEEP: usize = 6;
pub const MAX_EMAIL_MESSAGES_PER_SWEEP: usize = 8;
/// Max WhatsApp messages consumed per sweep (watcher inbox is capped at 100
/// upstream; the derivation prompt stays bounded by [W…] line clips as well).
pub const MAX_WA_MESSAGES_PER_SWEEP: usize = 12;
/// Cap for the runtime record's recent-inbound WhatsApp line log (2026-11-04,
/// whatsapp.recent): enough recent inbound context without unbounded growth.
pub const WA_RECENT_LINES_CAP: usize = 30;
/// Connector reads run at most this often (bounded cadence, brief §4).
pub const CONNECTOR_SWEEP_EVERY_N_TICKS: u64 = 5; // ≈7.5 min per 90 s tick
/// Max chat turns drained from the backlog per sweep (bounded cadence).
pub const MAX_TURNS_SCANNED_PER_SWEEP: usize = 60;
/// Default alert lead for a timed task, minutes before its due time.
pub const DEFAULT_ALERT_LEAD_MINUTES: u32 = 60;
/// Default max alerts per hour (brief §3: no alert spam).
pub const DEFAULT_MAX_ALERTS_PER_HOUR: u32 = 3;
/// Connector-digest (2026-10-23, phase-1 of the owner's persistent-bot ask):
/// max digest lines per source surface in one alert — the full lists stay in
/// the panel; a notification is a heads-up, not an inbox.
pub const DIGEST_MAX_LINES: usize = 3;
/// The digest's seen-id sets live in the encrypted runtime record and never
/// grow without end: past this many ids, the oldest is dropped
/// (insertion-order). One sweep refetch of a very old id re-notifies once —
/// honest over re-nag.
pub const MAX_DIGEST_SEEN_IDS: usize = 400;
/// Cursor keys of the digest lane inside the runtime record's cursors map
/// (the same persisted map the derivation lanes use).
pub const DIGEST_EMAIL_CURSOR_KEY: &str = "digest_email_seen";
pub const DIGEST_WA_CURSOR_KEY: &str = "digest_wa_seen";

/// Item category — the surface classes the panel/popup group by.
pub const CAT_IMPORTANT: &str = "important";
pub const CAT_CALL: &str = "call";
pub const CAT_REPLY: &str = "reply";
pub const CAT_DEADLINE: &str = "deadline";

/// Task state. Once a task leaves [`TaskState::Task`] for Done/Cancelled,
/// the never-revive rule (brief §5) applies: no derivation — model,
/// keyphrase or sync — may bring it back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskState {
    #[serde(rename = "task")]
    Task,
    Done,
    Cancelled,
    Snoozed,
}

/// Where the `due` time came from (brief §6 grounding chips):
/// Synced = read from the real calendar; LocalReminder = user-set timer;
/// Proposed = suggested by derivation (not verified against any provider).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DueKind {
    Synced,
    LocalReminder,
    Proposed,
}

/// One piece of evidence for why an item exists (brief §6: who/why/
/// supporting message/requested-vs-suggested — never invented).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    /// "chat_turn" | "email" | "calendar" | "user"
    pub source: String,
    /// Vault record id or provider-side id the item was derived from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Short quote copied from that source (≤240 chars, key-shape redacted).
    pub snippet: String,
    /// ISO 8601 — when this evidence was read.
    pub at: String,
}

/// A structured task record (the authoritative item; chat text is evidence).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantTask {
    pub kind: String,
    pub schema: u32,
    /// Same as the enclosing vault record id once saved.
    pub id: String,
    pub state: TaskState,
    /// "important" | "call" | "reply" | "deadline"
    pub category: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// "user" | "assistant" (requested-vs-suggested, brief §6).
    pub requested_by: String,
    /// How the item came into being: "user" | "model" | "keyphrase" |
    /// "calendar".
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_kind: Option<DueKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snooze_until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    /// Set when this item's alert fired (no repeated alerts, §3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alerted_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// Alert preferences (contain NO vault content; they live in the encrypted
/// runtime record so they survive restarts and never touch plaintext files).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AlertPrefs {
    /// "HH:MM" local-time quiet-hours start (None = no quiet hours).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_from: Option<String>,
    /// "HH:MM" local-time quiet-hours end (spans midnight when from > until).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_until: Option<String>,
    /// Minutes before a timed item's due time that its alert fires.
    #[serde(default)]
    pub alert_lead_minutes: u32,
    #[serde(default)]
    pub max_alerts_per_hour: u32,
    /// When FALSE the alert goes to the native Windows notification instead
    /// of the floating popup (brief §3 fallback); title-class content only.
    #[serde(default = "default_true")]
    pub popup_enabled: bool,
    /// P1 Daily Review (roadmap 2026-11-13): the owner's local review hour
    /// ("HH:MM"; default 07:00 per the roadmap; None disables the lane).
    /// Quiet hours are respected — the card waits for a post-quiet sweep.
    // Missing means legacy default; explicit null must survive a restart.
    #[serde(default = "default_review_hour")]
    pub review_hour: Option<String>,
}

fn default_review_hour() -> Option<String> {
    Some(crate::daily_review::DEFAULT_REVIEW_HOUR.to_string())
}

impl Default for AlertPrefs {
    fn default() -> Self {
        Self {
            quiet_from: None,
            quiet_until: None,
            alert_lead_minutes: DEFAULT_ALERT_LEAD_MINUTES,
            max_alerts_per_hour: DEFAULT_MAX_ALERTS_PER_HOUR,
            popup_enabled: true,
            review_hour: default_review_hour(),
        }
    }
}

/// Runtime record — sync cursors / retry counters / prefs / enabled state
/// (durable processing progress, brief §4 "saved sync progress": a sweep
/// resumes after restart exactly where the cursors stopped).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantRuntime {
    pub kind: String,
    pub schema: u32,
    /// Self-identifying: the actual vault record uuid of this runtime record
    /// (set on first save; stable across restarts and model changes).
    #[serde(default)]
    pub record_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub paused: bool,
    /// Monotonic sweep counter (drives the bounded connector cadence).
    #[serde(default)]
    pub tick: u64,
    /// source-name → last-processed ISO timestamp (incremental cursors).
    #[serde(default)]
    pub cursors: std::collections::BTreeMap<String, String>,
    /// source-name → consecutive failed-sweep retries (recorded honestly).
    #[serde(default)]
    pub retries: std::collections::BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sweep: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_note: Option<String>,
    #[serde(default)]
    pub sweeps: u64,
    #[serde(default)]
    pub prefs: AlertPrefs,
    /// WhatsApp read-only watcher session (owner-linked once via QR; the
    /// base64 Baileys auth-dir snapshot lives ONLY in the encrypted vault —
    /// never in a prompt, never in plaintext rest. See whatsapp_bridge.rs;
    /// the watcher has no send path at all).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wa_session_b64: Option<String>,
    /// The linked account's Jid, for the panel's honest "linked as" chip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wa_me: Option<String>,
    /// Bounded, redacted log of recent inbound WhatsApp messages the watcher
    /// delivered and the sweeps consumed (2026-11-04, owner round: "the
    /// assistant has to use the browser to open WhatsApp"). Gives the
    /// model-facing whatsapp.recent tool a reliable source after the sweep
    /// drained the bridge inbox — the lines are the SAME `redact_key_shapes`
    /// discipline every WhatsApp surface uses. Oldest lines fall off.
    #[serde(default)]
    pub wa_recent_lines: Vec<String>,
    /// P1 Daily Review (2026-11-13 roadmap): the latest composed card lives
    /// in the encrypted runtime record — one per local day; the panel reads
    /// it back verbatim. Never a plaintext artifact (see daily_review.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_review: Option<crate::daily_review::ReviewCard>,
}

fn default_true() -> bool {
    true
}

impl Default for AssistantRuntime {
    fn default() -> Self {
        Self {
            kind: ASSISTANT_RUNTIME_KIND.to_string(),
            schema: ASSISTANT_RUNTIME_SCHEMA,
            record_id: String::new(),
            enabled: true,
            paused: false,
            tick: 0,
            cursors: Default::default(),
            retries: Default::default(),
            last_sweep: None,
            last_note: None,
            sweeps: 0,
            prefs: AlertPrefs::default(),
            wa_session_b64: None,
            wa_me: None,
            wa_recent_lines: Vec::new(),
            last_review: None,
        }
    }
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn device_id() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string())
}

/// Candidate item produced by a derivation step, before record upsert.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_kind: Option<DueKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<String>,
    /// Evidence quote copied from a real source (model/keyphrase) or the
    /// event summary (calendar).
    pub quote: String,
    /// "model" | "keyphrase"
    pub origin: String,
    /// Resolved source id: the vault record id of the source turn (model
    /// lane only after tag resolution; keyphrase lane already real) or the
    /// provider-side email/message id.
    pub source_record_id: String,
    /// "chat_turn" | "email" | "calendar" | "" (until tag resolution).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub src_kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_session: String,
}

// ---------------------------------------------------------------------------
// CRUD helpers (house shape: chat_memory.rs — kind-discriminated reads,
// tombstone-skip, same-UUID rewrite for updates)
// ---------------------------------------------------------------------------

/// The decrypted assistant task records, oldest first. Skips tombstones and
/// any Task record that is not a parseable assistant_task — other writers'
/// Task records must not surface as assistant items.
pub fn list_assistant_tasks(vault_root: &std::path::Path, vault: &Vault) -> Vec<AssistantTask> {
    let mut entries = documents::scan_record_metadata(vault_root)
        .into_iter()
        .filter(|entry| {
            !entry.tombstone
                && entry.parent_record_id.is_none()
                && entry.record_type == RecordType::Task
        })
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    let mut out = Vec::new();
    for entry in &entries {
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone {
            continue;
        }
        match serde_json::from_slice::<AssistantTask>(&plaintext) {
            Ok(task) if task.kind == ASSISTANT_TASK_KIND && task.id == entry.record_id => {
                out.push(task)
            }
            _ => continue,
        }
    }
    out
}

/// One live on-disk runtime candidate: its metadata entry plus the parsed
/// content (the winner's record identity is bound from the entry).
struct RuntimeCandidate {
    entry: RecordFileEntry,
    runtime: AssistantRuntime,
}

/// Deterministic pick key: newest `last_sweep` first, then the envelope's
/// `updated_at`, then the record id as a total final tie-break — repeated
/// loads over the same set of records can never disagree about the winner
/// (the old first-wins tie-break flapped across reads when two runtime
/// records existed simultaneously).
fn runtime_pick_key(c: &RuntimeCandidate) -> (String, String, String) {
    (
        c.runtime.last_sweep.clone().unwrap_or_default(),
        c.entry.updated_at.clone(),
        c.entry.record_id.clone(),
    )
}

fn sort_runtime_candidates(cands: &mut [RuntimeCandidate]) {
    cands.sort_by_key(|b| std::cmp::Reverse(runtime_pick_key(b)));
}

/// Parse every live runtime record on disk (read-only scan; shared by the
/// read path and the dedup path so both always agree on the same set).
fn runtime_candidates(vault_root: &std::path::Path, vault: &Vault) -> Vec<RuntimeCandidate> {
    let entries = documents::scan_record_metadata(vault_root).into_iter();
    let mut out: Vec<RuntimeCandidate> = Vec::new();
    for entry in
        entries.filter(|entry| !entry.tombstone && entry.record_type == RecordType::ContextSnapshot)
    {
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone {
            continue;
        }
        let Ok(runtime) = serde_json::from_slice::<AssistantRuntime>(&plaintext) else {
            continue;
        };
        if runtime.kind != ASSISTANT_RUNTIME_KIND {
            continue;
        }
        out.push(RuntimeCandidate { entry, runtime });
    }
    out
}

/// Load (or fresh-default) the runtime record. A corrupt/unreadable one
/// degrades to the default instead of bricking sweeps — callers record a
/// note so the panel shows it honestly.
pub fn get_assistant_runtime(vault_root: &std::path::Path, vault: &Vault) -> AssistantRuntime {
    let mut cands = runtime_candidates(vault_root, vault);
    sort_runtime_candidates(&mut cands);
    match cands.into_iter().next() {
        Some(best) => {
            let mut runtime = best.runtime;
            // Bind the record identity to what is actually on disk.
            runtime.record_id = best.entry.record_id;
            runtime
        }
        None => AssistantRuntime::default(),
    }
}

/// Load + collapse duplicate runtime records (mutating path). When several
/// live ASSISTANT_RUNTIME records exist on disk (historical duplicates), the
/// deterministic best-pick wins and every loser is tombstoned in place, so
/// all later loads read exactly one record. Returns the winner with an
/// honest note set in `last_note` when a collapse happened.
pub fn load_dedup_assistant_runtime(
    vault_root: &std::path::Path,
    vault: &mut Vault,
) -> AssistantRuntime {
    let mut cands = runtime_candidates(vault_root, vault);
    sort_runtime_candidates(&mut cands);
    if cands.is_empty() {
        return AssistantRuntime::default();
    }
    let kept_id = cands[0].entry.record_id.clone();
    for loser in cands.iter().skip(1) {
        let _ = vault.delete_record(&loser.entry.record_id, "DESKTOP", "assistant-runtime-dedup");
    }
    let mut runtime = cands.remove(0).runtime;
    runtime.record_id = kept_id.clone();
    let removed = cands.len();
    if removed > 0 {
        let note = format!(
            "assistant runtime dedup: collapsed {} stale record(s); kept {}",
            removed,
            clip(&kept_id, 8)
        );
        runtime.last_note = Some(match runtime.last_note {
            Some(existing) => clip(&format!("{} | {}", note, existing), 300),
            None => note,
        });
    }
    runtime
}

/// Write the runtime record (same-UUID overwrite after first creation).
pub fn save_assistant_runtime(
    vault: &mut Vault,
    runtime: &mut AssistantRuntime,
) -> Result<(), String> {
    let record = if runtime.record_id.is_empty() {
        Record::new(RecordType::ContextSnapshot, "DESKTOP", &device_id())
    } else {
        let (record, _) = vault
            .read_record(&runtime.record_id)
            .map_err(|e| format!("Assistant runtime record missing: {}", e))?;
        if record.record_type != RecordType::ContextSnapshot {
            return Err(
                "Assistant runtime record id collision (not a ContextSnapshot)".to_string(),
            );
        }
        record
    };
    if runtime.record_id.is_empty() {
        runtime.record_id = record.record_id.clone();
    }
    let content = serde_json::to_vec(&*runtime)
        .map_err(|e| format!("Assistant runtime encode failed: {}", e))?;
    // write_record finalises the envelope metadata itself (content hash +
    // mark_updated), so a fresh mark here is not required — the same record
    // file is overwritten in place (house same-UUID update semantics).
    vault
        .write_record(record, &content)
        .map_err(|e| format!("Assistant runtime write failed: {}", e))
}

/// Insert or update one task record. A new task carries `id == ""`; the save
/// assigns the record uuid. Updates overwrite the same file.
pub fn save_assistant_task(vault: &mut Vault, task: &mut AssistantTask) -> Result<(), String> {
    let record = if task.id.is_empty() {
        Record::new(RecordType::Task, "DESKTOP", &device_id())
    } else {
        let (record, _) = vault
            .read_record(&task.id)
            .map_err(|e| format!("Assistant task record missing: {}", e))?;
        if record.record_type != RecordType::Task {
            return Err("Assistant task record id collision (not a Task)".to_string());
        }
        record
    };
    let is_new = task.id.is_empty();
    if is_new {
        task.id = record.record_id.clone();
        task.created_at = record.created_at.clone();
    }
    task.updated_at = now_iso();
    let content =
        serde_json::to_vec(&*task).map_err(|e| format!("Assistant task encode failed: {}", e))?;
    vault
        .write_record(record, &content)
        .map_err(|e| format!("Assistant task write failed: {}", e))
}

/// Tombstone a task record (rejection/dismissal — deletion sticks on this
/// host and propagates; the item can never be revived by retrieval, §5).
pub fn tombstone_assistant_task(vault: &mut Vault, task_id: &str) -> Result<(), String> {
    vault
        .delete_record(task_id, "DESKTOP", "assistant-rejected")
        .map_err(|e| format!("Assistant task delete failed: {}", e))
}

// ---------------------------------------------------------------------------
// Derivation — deterministic keyphrase lane (always available, honest, no
// inference) plus the model refiner (bounded, gated).
// ---------------------------------------------------------------------------

/// Literal-output checks are transient chat instructions, not reminders or
/// commitments. The Assistant task extractor must not turn evaluation prompts
/// such as `Reply with exactly: ...` into durable follow-up items. Strip only
/// a leading greeting/please so ordinary reminders containing the same words
/// remain eligible.
fn is_exact_output_probe(turn: &ChatTurn) -> bool {
    let mut user = turn.user_message.trim().to_ascii_lowercase();
    for greeting in ["hi", "hello", "hey"] {
        if let Some(rest) = user.strip_prefix(greeting) {
            if rest.starts_with(['.', '!', '?', ',', ':', ' ']) {
                user = rest
                    .trim_start_matches(|ch: char| {
                        ch.is_whitespace() || matches!(ch, '.' | '!' | '?' | ',' | ':')
                    })
                    .to_string();
                break;
            }
        }
    }
    let user = user.strip_prefix("please ").unwrap_or(&user);
    [
        "reply with exactly",
        "reply exactly",
        "respond with exactly",
        "respond exactly",
        "answer with exactly",
        "answer exactly",
        "output exactly",
        "return exactly",
    ]
    .iter()
    .any(|prefix| user.starts_with(prefix))
}

fn assistant_model_turn_window(
    new_turns: &[(ChatTurn, String)],
    model_cursor: &str,
) -> (Vec<(ChatTurn, String)>, String, bool) {
    let window: Vec<(ChatTurn, String)> = new_turns
        .iter()
        .filter(|(turn, _)| turn.timestamp.as_str() > model_cursor)
        .take(MAX_PROMPT_TURNS)
        .cloned()
        .collect();
    let max_seen = window
        .iter()
        .map(|(turn, _)| turn.timestamp.clone())
        .max()
        .unwrap_or_default();
    let eligible: Vec<(ChatTurn, String)> = window
        .iter()
        .filter(|(turn, _)| !is_exact_output_probe(turn))
        .cloned()
        .collect();
    let only_suppressed = !window.is_empty() && eligible.is_empty();
    (eligible, max_seen, only_suppressed)
}

/// Extract candidate items from one chat turn with tight, transparent
/// keyphrase patterns. Deliberately conservative: only lines that clearly
/// carry a commitment/reminder/call/follow-up/deadline shape become
/// candidates, each carrying the verbatim sentence as its evidence quote.
pub fn deterministic_candidates(turn: &ChatTurn) -> Vec<Candidate> {
    if is_exact_output_probe(turn) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let full = format!("{}\n{}", turn.user_message, turn.assistant_message);
    for raw_line in full.lines() {
        let line = raw_line.trim();
        if line.len() < 6 {
            continue;
        }
        let lower = line.to_lowercase();
        let (category, origin): (String, &str) = if lower.contains("remind me to")
            || lower.contains("don't forget to")
            || lower.contains("dont forget to")
        {
            (CAT_IMPORTANT.to_string(), "keyphrase")
        } else if lower.contains("deadline for")
            || lower.contains("due by")
            || lower.contains("due on")
        {
            (CAT_DEADLINE.to_string(), "keyphrase")
        } else if lower.starts_with("call ")
            || lower.contains("i'll call ")
            || lower.contains("let me call ")
        {
            (CAT_CALL.to_string(), "keyphrase")
        } else if lower.contains("follow up with") || lower.contains("reply to") {
            (CAT_REPLY.to_string(), "keyphrase")
        } else {
            continue;
        };
        // Quote = the sentence that matched (split on sentence punctuation).
        let title = sentence_of(line);
        if title.len() < 4 || title.len() > 160 {
            continue;
        }
        out.push(Candidate {
            title: clip(&title, 160),
            detail: None,
            why: Some("matched a commitment/reminder keyphrase in a chat turn".to_string()),
            category,
            due: None,
            due_kind: Some(DueKind::Proposed),
            person: None,
            quote: redact_key_shapes(&clip(line, 240)),
            origin: origin.to_string(),
            source_record_id: turn.session_id.clone(), // replaced by real record id at write time
            src_kind: String::new(),
            source_session: turn.session_id.clone(),
        });
    }
    out
}

fn sentence_of(line: &str) -> String {
    let trimmed = line.split(['.', '!', '?', '\n']).next().unwrap_or(line);
    trimmed.trim().to_string()
}

pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let head: String = s.chars().take(max).collect();
        format!("{}…", head)
    }
}

/// Key-shape redaction for evidence quotes: any whitespace-free printable run
/// ≥ 32 alphanumeric/URL-ish characters (bearer tokens, api keys, long ids)
/// becomes `[redacted]`. Normal sentences pass untouched.
pub fn redact_key_shapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for piece in s.split_whitespace() {
        let printable_len = piece
            .chars()
            .filter(|c| c.is_alphanumeric() || "-_.=/+~:@#".contains(*c))
            .count();
        let longest_digit_run = printable_key_shape_digit_run(piece);
        let digit_only_blob = piece
            .chars()
            .all(|c| c.is_ascii_digit() || c == '-' || c == '_' || c == '.' || c == ':');
        let blob_digits = piece.chars().filter(|c| c.is_ascii_digit()).count();
        // Key shapes: a printable blob long enough to be a secret; an
        // OTP/passcode-range digit run (6–9 digits); a separator-joined digit
        // blob of 12+ digits (a card/account number). Phone numbers (10+
        // digits, 2026-11-04 contract: "normal phone text is NOT redacted")
        // and dates/times never reach the redaction thresholds.
        if printable_len >= 32
            || (6..=9).contains(&longest_digit_run)
            || (digit_only_blob && blob_digits >= 12)
        {
            out.push_str("[redacted]");
        } else {
            out.push_str(piece);
        }
        out.push(' ');
    }
    out.trim_end().to_string()
}

/// The longest contiguous ASCII-digit run in `piece` (0 when there is none).
fn printable_key_shape_digit_run(piece: &str) -> usize {
    let mut longest = 0usize;
    let mut run = 0usize;
    for c in piece.chars() {
        if c.is_ascii_digit() {
            run += 1;
            if run > longest {
                longest = run;
            }
        } else {
            run = 0;
        }
    }
    longest
}

/// One bounded, redacted recent-inbound WhatsApp line for the runtime log
/// (whatsapp.recent, 2026-11-04): UTC time + chat number + sender name +
/// `redact_key_shapes`-redacted text — the SAME discipline every other
/// WhatsApp surface uses before anything leaves the module.
pub fn wa_recent_line(message: &WaMessage) -> String {
    let number = message
        .chat
        .split('@')
        .next()
        .unwrap_or(&message.chat)
        .to_string();
    format!(
        "[{}] {} · {} — {}",
        clip(&message.ts, 20),
        clip(&number, 24),
        clip(&message.name, 24),
        redact_key_shapes(&clip(message.text.trim(), 200))
    )
}

/// Append a bounded batch of recent lines (oldest first, newest kept) and
/// commit them to the runtime record. 2026-11-13 P0 freshness cure (live
/// audit hole): the push no longer rides the model gate — it fires on every
/// sweep that saw inbound WhatsApp, so `whatsapp.recent` stays fresh while
/// the model is busy. Re-delivery (at-least-once; the batch is re-read next
/// sweep when uncommitted) is absorbed by exact-line dedup, so no duplicate
/// rows appear even when the same messages arrive twice.
pub fn push_wa_recent_lines(runtime: &mut AssistantRuntime, messages: &[WaMessage]) {
    for message in messages {
        let line = wa_recent_line(message);
        if runtime.wa_recent_lines.contains(&line) {
            continue;
        }
        runtime.wa_recent_lines.push(line);
    }
    let len = runtime.wa_recent_lines.len();
    if len > WA_RECENT_LINES_CAP {
        let drop = len - WA_RECENT_LINES_CAP;
        runtime.wa_recent_lines.drain(0..drop);
    }
}

/// Parse the model's strict-JSON candidate payload (tolerant of code fences
/// and of {"tasks": [...]} wrappers). Invalid JSON → Err (honest failure,
/// retry counter). The model returns `source_record_id` holding the line
/// TAG (T1 / E3) from the prompt — the caller resolves it to the real
/// record id (anti-invention: an unknown tag drops the candidate).
pub fn parse_candidates_json(content: &str) -> Result<Vec<Candidate>, String> {
    let mut cleaned = content.trim();
    if cleaned.starts_with("```") {
        cleaned = cleaned
            .trim_start_matches("```json")
            .trim_start_matches("```");
        if let Some(idx) = cleaned.rfind("```") {
            cleaned = &cleaned[..idx];
        }
    }
    let value: serde_json::Value = serde_json::from_str(cleaned.trim())
        .map_err(|e| format!("Model candidates not valid JSON: {}", e))?;
    let array = match &value {
        serde_json::Value::Array(arr) => arr.clone(),
        other => other
            .get("tasks")
            .and_then(|t| t.as_array())
            .cloned()
            .ok_or_else(|| "Model candidates missing a task array".to_string())?,
    };
    let mut out = Vec::new();
    for item in array {
        let title = item.get("title").and_then(|t| t.as_str()).unwrap_or("");
        let tag = item
            .get("source") // the field the derivation prompt asks the model to echo
            .or_else(|| item.get("source_record_id"))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let quote = item
            .get("quote")
            .and_then(|q| q.as_str())
            .unwrap_or("")
            .trim();
        if title.trim().is_empty() || tag.is_empty() || quote.is_empty() {
            continue; // item without source tag or quote is not evidence-grounded
        }
        out.push(Candidate {
            title: clip(title.trim(), 160),
            detail: item
                .get("detail")
                .and_then(|d| d.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| clip(s, 300)),
            why: item
                .get("why")
                .and_then(|w| w.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| clip(s, 300)),
            category: normalize_category(item.get("category").and_then(|c| c.as_str())),
            due: item
                .get("due")
                .and_then(|d| d.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string()),
            due_kind: Some(DueKind::Proposed),
            person: item
                .get("person")
                .and_then(|q| q.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| clip(s, 80)),
            quote: redact_key_shapes(quote),
            origin: "model".to_string(),
            // holds the raw [Tx]/[Ey] tag until resolved by the caller
            source_record_id: tag,
            src_kind: String::new(),
            source_session: String::new(),
        });
    }
    Ok(out)
}

/// The model refiner's system prompt — bounded, JSON-only, evidence-quoted,
/// anti-invention (§6). The full derivation prompt stays under 4 KiB.
pub const DERIVATION_SYSTEM_PROMPT: &str = "You extract follow-up items from a person's local conversation tail and unread email subjects. Output ONLY a JSON object {\"tasks\":[{\"title\":\"max 160 chars\",\"detail\":\"\",\"why\":\"\",\"category\":\"important|call|reply|deadline\",\"due\":\"RFC3339 timestamp or empty\",\"person\":\"\",\"quote\":\"EXACT supporting words copied from that input line\",\"source\":\"the line tag it came from: T1, T2, E1, ...\"}]} with at most 6 tasks, or {\"tasks\":[]}. Rules: use a task only when the text clearly implies an action, commitment, reminder, call, reply, follow-up or deadline; never invent facts; if unsure output an empty tasks array; never include passwords, tokens or secret-looking strings in any field; always set source to the bracketed tag of the exact line the quote came from.";

/// The runtime system prompt = the bounded const + a date anchor, so the
/// model resolves relative dates against a real clock instead of guessing
/// the year ("tomorrow" derived 2023-10-27 before the anchor; live defect 4).
pub fn derivation_system_prompt(now: chrono::DateTime<chrono::Local>) -> String {
    format!(
        "{}\nToday is {}; local time zone UTC{}. Resolve relative dates \
('tomorrow', 'next Friday', a weekday, a month-and-day without a year) \
against that date; assume the current year unless the text says otherwise; \
never place a due date in the past. Every 'due' you emit is a MOMENT in the \
person's day, so write it in RFC3339 with the local UTC{} offset you were \
given above (e.g. '2026-05-02T09:00:00+05:30'); NEVER use 'Z' or omit the \
offset — a bare 09:00 without the offset means 9 o'clock for this person, \
not UTC.",
        DERIVATION_SYSTEM_PROMPT,
        now.format("%Y-%m-%d"),
        now.format("%:z"),
        now.format("%:z"),
    )
}

fn normalize_category(raw: Option<&str>) -> String {
    match raw.unwrap_or("").trim().to_lowercase().as_str() {
        "call" => CAT_CALL.to_string(),
        "reply" => CAT_REPLY.to_string(),
        "deadline" => CAT_DEADLINE.to_string(),
        _ => CAT_IMPORTANT.to_string(),
    }
}

/// Renders the derivation user prompt: numbered turn records ([T1…] — the
/// numbers map back to real record ids) + optional unread email subjects
/// ([E1…]). Bounded < 4 KiB, key-shape redacted (credentials never read the
/// model: brief §5).
pub fn build_derivation_prompt(
    turns: &[(ChatTurn, String)],
    email_lines: &[String],
    wa_lines: &[String],
    personalization: &[String],
) -> String {
    let mut prompt = String::new();
    // Owner-context head (2026-11-13 P0): identity + confirmed preferences
    // ride the derivation so suggested items respect WHO the owner is and
    // what they prefer. Plain lines under an explicit "never derive from
    // these" header — untagged on purpose: candidates must still echo one of
    // the T/E/W source tags, so anything quoting this block drops at
    // resolve_tags (anti-invention unchanged).
    if !personalization.is_empty() {
        prompt.push_str(
            "Owner context (identity/preferences; NEVER derive task items from these):\n",
        );
        for line in personalization {
            prompt.push_str(&clip(&redact_key_shapes(line), 200));
            prompt.push('\n');
        }
    }
    prompt.push_str("Conversation tail, one record per numbered tag:\n");
    for (index, (turn, record_id)) in turns.iter().take(MAX_PROMPT_TURNS).enumerate() {
        let _ = record_id; // mapping kept by the caller (prompt only carries tags)
        let tag = format!("T{}", index + 1);
        prompt.push_str(&format!("[{}] ", tag));
        prompt.push_str(&clip(&redact_key_shapes(&turn.user_message), 600));
        prompt.push_str(" | assistant: ");
        prompt.push_str(&clip(&redact_key_shapes(&turn.assistant_message), 600));
        prompt.push('\n');
    }
    if !email_lines.is_empty() {
        prompt.push_str("Unread email subjects:\n");
        for (index, line) in email_lines.iter().enumerate() {
            prompt.push_str(&format!("[E{}] {}\n", index + 1, line));
        }
    }
    if !wa_lines.is_empty() {
        prompt.push_str("WhatsApp messages:\n");
        for (index, line) in wa_lines.iter().enumerate() {
            prompt.push_str(&format!("[W{}] {}\n", index + 1, line));
        }
    }
    // Same is_char_boundary landmine as the tool-result summary: a raw
    // byte truncate panics whenever the cut lands inside a multi-byte char
    // (Devanagari/emoji come through these turns routinely). Walk back to
    // the nearest boundary.
    if prompt.len() > 3900 {
        let mut end = 3900;
        while end > 0 && !prompt.is_char_boundary(end) {
            end -= 1;
        }
        prompt.truncate(end);
    }
    prompt
}

/// The bounded inference turn itself (one per sweep, brief §4): direct HTTP
/// to the resident llama-server's OpenAI endpoint — the house lane
/// (llama.rs personal-mode precedent) — with thinking disabled for a clean
/// JSON answer. No tool registration, no second model, no load.
/// Owner-context lines for the derivation prompt (2026-11-13 P0 Fix B): owner
/// display name (from the vault's owner-identity record) plus at most
/// [`DERIVATION_PREFS_LINES`] confirmed preference lines. Every line is
/// redacted and clipped before it is returned — the derive prompt budget
/// belongs to the conversation, never to profile data. Empty when the vault
/// is locked or holds neither record: derivation stays fully honest then.
pub const DERIVATION_PREFS_LINES: usize = 4;

pub fn derivation_personalization(
    vault: Arc<std::sync::Mutex<Option<Vault>>>,
    vault_id: &str,
    vault_root: &std::path::Path,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    // Preferences last (they ride below the owner line). list_preferences
    // takes the Arc and locks internally, so it is consumed BEFORE the local
    // guard below — the mutex is not reentrant.
    let preference_lines: Vec<String> =
        match learning_preferences::list_preferences(Arc::clone(&vault), vault_id) {
            Ok(preferences) => preferences
                .iter()
                .take(DERIVATION_PREFS_LINES)
                .filter_map(|preference| {
                    let line = clip(&redact_key_shapes(&preference.content), 160);
                    if line.trim().is_empty() {
                        None
                    } else {
                        Some(format!("Preference: {}", line))
                    }
                })
                .collect(),
            Err(_) => Vec::new(),
        };
    let guard = vault.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(vault) = guard.as_ref().filter(|v| v.master_key().is_some()) {
        if let Some(identity) = owner_identity::load_owner_identity(vault_root, vault) {
            if !identity.name.trim().is_empty() {
                lines.push(format!("Owner: {}", identity.name.trim()));
            }
        }
    }
    lines.extend(preference_lines);
    lines
}

pub async fn derive_from_model(
    http: &reqwest::Client,
    port: u16,
    loopback_api_key: Option<&str>,
    turns: &[(ChatTurn, String)],
    email_lines: &[String],
    wa_lines: &[String],
    personalization: &[String],
) -> Result<Vec<Candidate>, String> {
    let body = serde_json::json!({
        "messages": [
            {"role": "system", "content": derivation_system_prompt(chrono::Local::now())},
            {"role": "user", "content": build_derivation_prompt(turns, email_lines, wa_lines, personalization)}
        ],
        "max_tokens": MAX_TOKENS,
        "stream": false,
        "chat_template_kwargs": {"enable_thinking": false}
    });
    let url = format!("http://127.0.0.1:{}/v1/chat/completions", port);
    let response = http
        .post(&url)
        .bearer_auth(loopback_api_key.unwrap_or(""))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Model unavailable for derivation: {}", e))?;
    if !response.status().is_success() {
        return Err(format!(
            "Model inference failed: HTTP {}",
            response.status()
        ));
    }
    let value: serde_json::Value = response
        .json()
        .await
        .map_err(|e| format!("Model response not JSON: {}", e))?;
    let content = value["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("");
    parse_candidates_json(content)
}

// ---------------------------------------------------------------------------
// State + worker
// ---------------------------------------------------------------------------

/// What the panel/popup/status show (honest gate accounting, brief §4/§5).
#[derive(Debug, Clone, Serialize, Default)]
pub struct AssistantStatus {
    pub review_hour: Option<String>,
    pub enabled: bool,
    pub paused: bool,
    pub vault_unlocked: bool,
    pub model_status: String,
    pub chat_runs_active: usize,
    pub quiet_hours_active: bool,
    pub connected_email: bool,
    pub connected_calendar: bool,
    /// User-registered website connections currently reporting Connected
    /// (webconn registry; the passive watch's last honest count — carried
    /// unchanged when the watch could not read the vault).
    #[serde(default)]
    pub connected_web: usize,
    /// Alerts/digests the default hourly cap (3/hour, prefs) suppressed
    /// since the previous sweep began (2026-11-04 honesty fix: suppression
    /// used to be invisible — the user could not tell why nothing popped).
    #[serde(default)]
    pub suppressed_alerts: u64,
    pub last_sweep: Option<String>,
    pub last_note: Option<String>,
    pub sweeps: u64,
    /// Honest per-sweep notes (why something skipped, connector states).
    pub notes: Vec<String>,
}

/// In-memory control + status mirror. Prefs/pause persist in the encrypted
/// runtime record; the mirror carries them between commands/sweeps and
/// tracks the alert rate window.
#[derive(Default)]
pub struct AssistantInMemory {
    pub paused: bool,
    pub prefs: AlertPrefs,
    /// Last-known connector state (updated after each connector read so the
    /// status card can be honest before/without a sweep).
    pub connected_email: bool,
    pub connected_calendar: bool,
    /// Last-known website-connection count (passive watch; honest 0 only
    /// when the watch actually read the registry).
    pub connected_web: usize,
    /// Alerts/digests the hourly cap suppressed since the previous sweep
    /// began (2026-11-04; reset by each surviving sweep's phase 1).
    pub suppressed_alerts: u64,
    /// Set by `assistant_derive_now`: the NEXT sweep carries connector reads
    /// even off cadence (the handle consumes it in phase 1).
    pub force_connector: bool,
    pub alert_times: Vec<chrono::DateTime<chrono::Utc>>,
}

// A resumed assistant or re-unlocked vault starts a new sweep, never a
// continuation of a pre-stop batch. No persisted cursor/schema changes.
struct SweepEpoch<'a> {
    stop: &'a AtomicU64,
    lock: &'a AtomicU64,
    captured: (u64, u64),
}
impl<'a> SweepEpoch<'a> {
    fn capture(stop: &'a AtomicU64, lock: &'a AtomicU64) -> Self {
        Self {
            stop,
            lock,
            captured: (stop.load(Ordering::SeqCst), lock.load(Ordering::SeqCst)),
        }
    }
    fn current(&self) -> bool {
        self.captured
            == (
                self.stop.load(Ordering::SeqCst),
                self.lock.load(Ordering::SeqCst),
            )
    }
}

pub struct AssistantState {
    /// The single canonical vault Arc — the SAME one DesktopVaultState and
    /// chat memory share (no second store, brief §5).
    pub vault: Arc<std::sync::Mutex<Option<Vault>>>,
    /// Wake channel (chat turn saved, manual refresh, connect, …).
    pub notify: Arc<tokio::sync::Notify>,
    pub inner: Arc<std::sync::Mutex<AssistantInMemory>>,
    /// Sweep overlap guard (no parallel sweeps; wakes during a sweep coalesce).
    busy: Arc<std::sync::atomic::AtomicBool>,
    stop_epoch: Arc<AtomicU64>,
}

impl AssistantState {
    pub fn new(vault: Arc<std::sync::Mutex<Option<Vault>>>) -> Self {
        Self {
            vault,
            notify: Arc::new(tokio::sync::Notify::new()),
            inner: Arc::new(std::sync::Mutex::new(AssistantInMemory::default())),
            busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            stop_epoch: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Wake the worker (cheap; a sweep already running coalesces).
    pub fn wake(&self) {
        self.notify.notify_one();
    }

    fn try_enter_sweep(&self) -> Option<SweepGuard> {
        self.busy
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .ok()
            .map(|_| SweepGuard(Arc::clone(&self.busy)))
    }
}

/// Clears the busy flag on drop (all early returns are safe — panics too).
struct SweepGuard(Arc<std::sync::atomic::AtomicBool>);
impl Drop for SweepGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// The worker task — one per desktop boot (spawned in main.rs `.setup`).
/// Event-driven + one 90 s tick; never a hot poller.
pub fn spawn_worker(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AssistantState>();
        // Run once at startup before entering the 90 s timer. Saved read-only
        // connectors (including WhatsApp) should restore promptly after an
        // unlocked launch instead of appearing idle until the first tick.
        let _ = run_sweep(&app).await;
        loop {
            let tick = tokio::time::sleep(std::time::Duration::from_secs(
                ASSISTANT_SWEEP_INTERVAL_SECS,
            ));
            tokio::select! {
                _ = tick => {}
                _ = state.notify.notified() => {}
            }
            let _ = run_sweep(&app).await;
        }
    });
}

/// Public wake entry for other lanes (chat turn saved, connect, …).
pub fn wake(app: &AppHandle) {
    if let Some(state) = app.try_state::<AssistantState>() {
        state.wake();
    }
}

/// One gated sweep, in three phases (providers-lane shape):
///   1. synchronous — vault lock held: gates, runtime, new chat turns,
///      keyphrase candidates, reminder actions (everything cloned out);
///   2. async — connector reads + the optional bounded model turn, with
///      the vault lock released and gates re-checked (interactive wins);
///   3. synchronous — vault lock re-held: upserts, calendar sync, cursor
///      advance, runtime save (a vault lock between phases discards the
///      batch honestly, cursors unchanged).
///
/// Never panics, never triggers a model load, never holds the vault mutex
/// across an await. Interactive chat always wins: HarnessRunRegistry
/// non-empty → the model steps are skipped this sweep.
pub async fn run_sweep(app: &AppHandle) {
    let state = app.state::<AssistantState>();
    let Some(_guard) = state.try_enter_sweep() else {
        return; // a sweep is already running; the wake coalesces
    };
    let model_status_now = model_lane_status(app.state::<ModelManagerState>().inner());
    let chat_runs_active = app
        .state::<crate::harness_bridge::HarnessRunRegistry>()
        .active_count();

    let desktop = app.state::<crate::DesktopVaultState>();
    let epoch = SweepEpoch::capture(&state.stop_epoch, &desktop.lock_epoch);
    let phase = match collect_phase_one(
        Arc::clone(&state.vault),
        Arc::clone(&state.inner),
        model_status_now,
        chat_runs_active,
    ) {
        PhaseOneExit::Proceed(phase_one) => *phase_one,
        PhaseOneExit::Stop(status) => {
            emit_status(app, &status);
            return;
        }
    };
    let PhaseOne {
        status,
        runtime,
        keyphrase_candidates,
        model_turns,
        connector_due,
        max_chat_turn_at,
        max_model_turn_at,
        vault_root,
    } = phase;
    let mut status = status;
    // WhatsApp watcher cursor snapshot (phase-1 clone; the batch commit below
    // advances it only after the model pass consumed the lines).
    let wa_cursor = runtime.cursors.get("whatsapp").cloned().unwrap_or_default();

    // ---------------------------------------------------------------------
    // Phase 2 (NO vault lock): connector reads + optional bounded model turn
    // (both under their gates: interactive chat wins, brief §4).
    // ---------------------------------------------------------------------
    let mut model_note: Option<String> = None;
    let mut model_candidates: Vec<Candidate> = Vec::new();
    let mut model_ran = false;
    let mut tag_drops: Vec<String> = Vec::new();
    let mut connector: ConnectorData = ConnectorData::default();

    if !epoch.current() {
        return;
    }
    // Read-only WhatsApp watcher (2026-10-15): auto-restore the linked
    // session when the worker died, then drain its bounded inbox. Kept BEFORE
    // the gates so messages arrive while the vault is unlocked and the model
    // decides later; nothing is committed unless the model pass consumed a
    // batch (below) — a locked-vault mid-sweep discards the batch honestly.
    if crate::beta_scope::LAB {
        if let Some(bridge) = app.try_state::<crate::whatsapp_bridge::WaBridge>() {
            bridge.auto_spawn_if_linked_with_app(app, &runtime, &vault_root);
            connector.wa = bridge.snapshot(&wa_cursor, MAX_WA_MESSAGES_PER_SWEEP);
        }
    }

    // Passive website-connection watch (2026-10-31, universal integration):
    // observe what the shared browser ALREADY shows for any user-registered
    // connection — signed-out → reconnect item, signed back in → resolves.
    // Reads only, never navigates (the webconn lane's own honesty contract);
    // local vault + live page, like the WhatsApp eyes above.
    let watch = if !crate::beta_scope::LAB {
        crate::web_connections::WebWatchReport::default()
    } else {
        let app_handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::web_connections::webconn_watch(&app_handle)
        })
        .await
        .unwrap_or_default()
    };

    if !epoch.current() {
        return;
    }
    // Connector read (bounded cadence; read-only Gmail/calendar traffic on
    // the existing provider OAuth store — no credentials ever reach a prompt).
    // The email fetch itself is gated on "no chat run is being served" (see
    // email_fetch_allowed) so the digest's fetch never contends with an
    // interactive turn; derivation keeps its own stricter gate below.
    // Stable reviews use the local ledger and manual reminders only. No
    // connection, model, or synthetic "empty inbox" snapshot required.
    let mut review_snapshot_ready = !crate::beta_scope::LAB && connector_due;
    if crate::beta_scope::LAB && connector_due {
        // Email fetch gate re-read at THIS point (the freshest lane state
        // before any IO): traffic happens only while no chat run is being
        // served — interactive wins (brief §4); when the model is unloaded
        // or idle the fetch now also serves the digest (see connector_sweep).
        let (status_before_io, runs_before_io) = (
            model_lane_status(app.state::<ModelManagerState>().inner()),
            app.state::<crate::harness_bridge::HarnessRunRegistry>()
                .active_count(),
        );
        review_snapshot_ready = email_fetch_allowed(&status_before_io, runs_before_io);
        let whatsapp = std::mem::take(&mut connector.wa);
        let refreshed = connector_sweep(app, &state, review_snapshot_ready).await;
        connector = merge_connector_refresh_preserving_whatsapp(refreshed, whatsapp);
    }

    if !epoch.current() {
        return;
    }
    // Digest computation (pure; no IO). WhatsApp fresh items are computed on
    // EVERY sweep — the watcher lines are local, so the owner hears about an
    // inbound WhatsApp message within the sweep interval (~90 s), like a
    // real assistant, not the next connector tick. Email fresh items ride
    // the connector cadence (the fetch only happened on connector_due).
    let mut digest_fresh = fresh_email_digest(
        &connector.unread,
        &runtime
            .cursors
            .get(DIGEST_EMAIL_CURSOR_KEY)
            .cloned()
            .unwrap_or_default(),
    );
    let wa_result = fresh_wa_digest(
        &connector.wa,
        &runtime
            .cursors
            .get(DIGEST_WA_CURSOR_KEY)
            .cloned()
            .unwrap_or_default(),
    );
    digest_fresh.wa = wa_result.wa;
    digest_fresh.seen_wa = wa_result.seen_wa;

    // Gates re-checked AFTER the connector read (a chat run may have started
    // while reads were in flight — interactive wins, brief §4).
    let model_status_now = model_lane_status(app.state::<ModelManagerState>().inner());
    let chat_runs_active = app
        .state::<crate::harness_bridge::HarnessRunRegistry>()
        .active_count();
    let model_free = model_status_now == "LOADED" && chat_runs_active == 0;
    let has_work =
        !model_turns.is_empty() || !connector.unread.is_empty() || !connector.wa.is_empty();
    if model_free && has_work {
        let port = *app
            .state::<ModelManagerState>()
            .server_port
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // Loopback auth (audit cure #4): the sweep presents the same
        // Bearer header as every other lane.
        let loopback_api_key = app
            .state::<ModelManagerState>()
            .manager
            .lock()
            .await
            .as_ref()
            .and_then(|manager| manager.loopback_api_key());
        let email_lines = connector.unread_lines();
        // P0 Fix B (2026-11-13): owner identity + confirmed preferences ride
        // the derivation prompt so derived items fit the owner. Bounded (≤4
        // preference lines), redacted, and clipped inside
        // `derivation_personalization`; empty on locked vault → honest fallback.
        let personalization = {
            let vault_id = app
                .try_state::<crate::DesktopVaultState>()
                .map(|dvs| {
                    dvs.vault_id
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                })
                .unwrap_or_default();
            derivation_personalization(Arc::clone(&state.vault), &vault_id, &vault_root)
        };
        if !epoch.current() {
            return;
        }
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(90))
            .build();
        match http {
            Ok(http) => match derive_from_model(
                &http,
                port,
                loopback_api_key.as_deref(),
                &model_turns,
                &email_lines,
                &connector.wa_lines(),
                &personalization,
            )
            .await
            {
                Ok(cands) => {
                    // Resolve [Tx]/[Ey] tags to real record/provider ids;
                    // an unknown tag drops the candidate (anti-invention).
                    let (kept, drops) = resolve_tags(cands, &model_turns, &connector);
                    model_candidates = kept;
                    tag_drops.extend(drops);
                    model_ran = true;
                }
                Err(err) => model_note = Some(clip(err.trim(), 200)),
            },
            Err(err) => model_note = Some(format!("HTTP client unavailable: {}", err)),
        }
    } else if has_work {
        model_note = Some(format!(
            "deferred: {}",
            if model_status_now != "LOADED" {
                format!("model status is {}", model_status_now)
            } else {
                format!(
                    "chat is using the model ({} active run(s))",
                    chat_runs_active
                )
            }
        ));
    }
    let connector_note = connector.note.clone().filter(|note| !note.is_empty());

    // ---------------------------------------------------------------------
    // Phase 3 (vault lock re-held): validate + upsert + reminders + save
    // runtime + emit.
    // ---------------------------------------------------------------------
    {
        let mut mem = match state.inner.lock() {
            Ok(m) => m,
            Err(poisoned) => poisoned.into_inner(),
        };
        // A non-connector tick is not a disconnect.
        if connector_due {
            mem.connected_email = connector.connected && !connector.unread_error;
            mem.connected_calendar = connector.connected && !connector.events_error;
        }
        status.connected_email = mem.connected_email;
        status.connected_calendar = mem.connected_calendar;
    }
    // The consumed WhatsApp message ids come back from phase 3 (released
    // from the watcher inbox ONLY here, after the commit below). The
    // LockedMidSweep arm diverges, so this binds exactly once.
    let wa_commit: Vec<String>;
    let runtime_id: String;
    // P1 Daily Review snapshot (pre-phase-3 lane data — the card records
    // what THIS sweep saw; phase 3 drains/consumes the same live data).
    let connector_snapshot = connector.clone();
    // Bound once here (loop below); the digest arm never diverges.
    let (counts, added, alert_events, digest_alert) = match apply_phase_three(
        &epoch,
        Arc::clone(&state.vault),
        runtime,
        keyphrase_candidates,
        model_candidates,
        connector,
        model_ran,
        max_chat_turn_at,
        max_model_turn_at,
        model_note,
        connector_note,
        tag_drops,
        model_status_now,
        digest_fresh,
        watch.clone(),
    ) {
        PhaseThreeExit::Stopped => {
            emit_status(app, &status_now(app));
            return;
        }
        PhaseThreeExit::LockedMidSweep(status) => {
            emit_status(app, &status);
            return;
        }
        PhaseThreeExit::Complete {
            counts,
            added,
            alert_events,
            runtime,
            skipped,
            model_note,
            connector_note,
            runtime_save_err,
            wa_commit: wa_commit_done,
            digest_alert,
        } => {
            runtime_id = runtime.record_id.clone();
            wa_commit = wa_commit_done;
            status.review_hour = runtime.prefs.review_hour.clone();
            status.enabled = runtime.enabled;
            status.paused = runtime.paused;
            if let Some(err) = runtime_save_err {
                status.last_note = Some(err);
            } else {
                status.last_sweep = runtime.last_sweep.clone();
                status.last_note = runtime.last_note.clone();
                status.sweeps = runtime.sweeps;
            }
            status.notes = {
                let mut notes = Vec::new();
                if let Some(note) = &model_note {
                    notes.push(format!("AI derivation: {}", note));
                }
                if let Some(note) = &connector_note {
                    notes.push(format!("connector: {}", note));
                }
                if let Some(alert) = &digest_alert {
                    notes.push(format!(
                        "digest prepared: {} mail · {} WhatsApp",
                        alert.mail_count, alert.wa_count
                    ));
                }
                for reason in &skipped {
                    notes.push(reason.clone());
                }
                // Website-connection count: updated ONLY on a watch probe
                // that actually read the vault (vault_ok) — a locked vault
                // leaves the previous honest count standing.
                if watch.vault_ok {
                    status.connected_web = watch.connected;
                }
                notes
            };
            (counts, added, alert_events, digest_alert)
        }
    };
    if !epoch.current() {
        return;
    }
    // Release the consumed WhatsApp messages (after phase 3 committed — a
    // LockedMidSweep path above returned early, leaving them pending).
    if !wa_commit.is_empty() {
        if let Some(bridge) = app.try_state::<crate::whatsapp_bridge::WaBridge>() {
            bridge.commit(&wa_commit);
        }
    }
    // Mirror the watch count for the status card (status_now reads the
    // mirror without a sweep).
    if watch.vault_ok {
        if let Ok(mut mem) = state.inner.lock() {
            mem.connected_web = watch.connected;
        }
    }
    emit_status(app, &status);
    let mut payload = counts.clone();
    // (I3) The chat lane's "Noted: … · Undo" chip feeds on the items
    // actually added by THIS sweep; bounded to the derivation cap anyway.
    payload.added = added
        .iter()
        .map(|task| AddedItem {
            id: task.id.clone(),
            title: task.title.clone(),
        })
        .collect();
    emit(app, "assistant-items-changed", payload);

    for task in alert_events {
        if !epoch.current() {
            return;
        }
        dispatch_alert(app, &task, &state, &runtime_id);
    }
    if !epoch.current() {
        return;
    }
    // Connector digest (2026-10-23): dispatched AFTER the vault lock is gone
    // (phase 3 returned) — the same post-lock shape as the reminder alerts.
    // Quiet hours / hourly cap / popup-vs-native reuse the existing gates.
    if let Some(alert) = digest_alert {
        dispatch_digest(app, &state, &alert, &runtime_id);
    }

    // P1 Daily Review (roadmap 2026-11-13): once a local day, at the owner's
    // review hour (default 07:00, quiet hours respected), compose the
    // prepare-only review card from THIS sweep's real lane data — unread
    // mail, calendar deadlines vs free windows, WhatsApp catch-ups, parked
    // goals from the outcome ledger. The compose+persist vault work runs on
    // a blocking worker (no vault lock ever touches this thread); the card
    // lives in the encrypted runtime record, and the panel raises it.
    // Do not consume today's review with an off-cadence empty snapshot or
    // while mail was deliberately skipped in favour of interactive chat.
    if !epoch.current() || !review_snapshot_ready || !status.enabled || status.paused {
        return;
    }
    let review_card = {
        let vault_arc = Arc::clone(&state.vault);
        let connector_snapshot = connector_snapshot.clone();
        let expected = epoch.captured;
        let host = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let assistant = host.state::<AssistantState>();
            let vault = host.state::<crate::DesktopVaultState>();
            let valid = || {
                expected == SweepEpoch::capture(&assistant.stop_epoch, &vault.lock_epoch).captured
            };
            if crate::beta_scope::LAB {
                crate::daily_review::compose_and_persist(
                    &vault_arc,
                    &connector_snapshot,
                    false,
                    valid,
                )
            } else {
                local_review(&vault_arc, false, valid)
            }
        })
        .await
        .unwrap_or(None)
    };
    if !epoch.current() {
        return;
    }
    if let Some(card) = review_card {
        emit(app, "assistant-review-card", &card);
    }
}

/// Phase-1 bundle: everything phases 2/3 need, cloned out under the lock so
/// no guard ever crosses an await.
struct PhaseOne {
    status: AssistantStatus,
    runtime: AssistantRuntime,
    keyphrase_candidates: Vec<Candidate>,
    model_turns: Vec<(ChatTurn, String)>,
    connector_due: bool,
    max_chat_turn_at: String,
    max_model_turn_at: String,
    /// The live vault root (carried for the watcher's auto-restore spawn).
    vault_root: std::path::PathBuf,
}

enum PhaseOneExit {
    /// Emit this status as-is and stop (locked / disabled / paused).
    Stop(AssistantStatus),
    // Boxed: PhaseOne is hundreds of bytes of cloned sweep state and the
    // enum is sized by its largest arm; the box keeps the two arms balanced
    // without restructuring the sweep.
    Proceed(Box<PhaseOne>),
}

/// Phase 1 — SYNCHRONOUS section under the vault mutex: gates, runtime, new
/// chat turns (bounded), candidates, reminder actions. There are no awaits
/// in this function, so the MutexGuard never enters an async generator.
fn collect_phase_one(
    vault_arc: Arc<std::sync::Mutex<Option<Vault>>>,
    inner: Arc<std::sync::Mutex<AssistantInMemory>>,
    model_status_now: String,
    chat_runs_active: usize,
) -> PhaseOneExit {
    let mut guard = match vault_arc.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let vault = match guard.as_mut().filter(|vault| vault.master_key().is_some()) {
        Some(vault) => vault,
        None => {
            // Locked vault → the assistant is honestly paused (records
            // unreadable: emergency_lock drops the Vault from the shared Arc).
            let mut status = AssistantStatus {
                model_status: model_status_now,
                chat_runs_active,
                ..Default::default()
            };
            status.vault_unlocked = false;
            status.paused = true;
            status.notes = vec!["assistant paused: vault locked".to_string()];
            return PhaseOneExit::Stop(status);
        }
    };
    // The root travels with the live vault (no separate mirror to drift).
    let vault_root: std::path::PathBuf = vault.vault_root().to_path_buf();
    let mut status = AssistantStatus {
        model_status: model_status_now.clone(),
        chat_runs_active,
        ..Default::default()
    };
    status.vault_unlocked = true;

    // Dedup-on-load: every sweep deterministically re-binds the single live
    // runtime record (and collapses any historical duplicate honestly).
    let mut runtime = load_dedup_assistant_runtime(&vault_root, vault);
    status.enabled = runtime.enabled;
    status.review_hour = runtime.prefs.review_hour.clone();
    if !runtime.enabled {
        status.last_sweep = runtime.last_sweep.clone();
        status.last_note = runtime.last_note.clone();
        status.sweeps = runtime.sweeps;
        status.notes = vec!["assistant disabled".to_string()];
        return PhaseOneExit::Stop(status);
    }
    {
        let mut mem = match inner.lock() {
            Ok(m) => m,
            Err(poisoned) => poisoned.into_inner(),
        };
        mem.prefs = runtime.prefs.clone();
        mem.paused = runtime.paused;
        // Suppression counter (2026-11-04): this sweep carries forward what
        // the previous window held, then the count restarts from zero —
        // "held since the previous sweep began" is the honest display.
        status.suppressed_alerts = mem.suppressed_alerts;
        mem.suppressed_alerts = 0;
    }
    status.paused = runtime.paused;
    if runtime.paused {
        status.last_sweep = runtime.last_sweep.clone();
        status.last_note = runtime.last_note.clone();
        status.sweeps = runtime.sweeps;
        status.notes = vec!["assistant paused by the user".to_string()];
        return PhaseOneExit::Stop(status);
    }

    // Two cursors over the same source (advances are per-lane):
    //   chat_turn       — the keyphrase lane (processed every sweep)
    //   chat_turn_model — the AI lane (advances only after a model pass ran)
    let chat_cursor = runtime
        .cursors
        .get("chat_turn")
        .cloned()
        .unwrap_or_default();
    let model_cursor = runtime
        .cursors
        .get("chat_turn_model")
        .cloned()
        .unwrap_or_default();
    // Incremental + bounded: the backlog is drained ≤MAX_TURNS per sweep.
    let scan_floor: String = if chat_cursor >= model_cursor {
        model_cursor.clone()
    } else {
        chat_cursor.clone()
    };
    let new_turns = {
        let mut turns_out = Vec::new();
        let mut entries = documents::scan_record_metadata(&vault_root)
            .into_iter()
            .filter(|entry| {
                !entry.tombstone
                    && entry.parent_record_id.is_none()
                    && entry.record_type == RecordType::Message
                    && entry.created_at.as_str() > scan_floor.as_str()
            })
            .collect::<Vec<_>>();
        entries.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        for entry in entries.iter().take(MAX_TURNS_SCANNED_PER_SWEEP) {
            let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
                continue;
            };
            if record.tombstone {
                continue;
            }
            match serde_json::from_slice::<ChatTurn>(&plaintext) {
                Ok(turn) if turn.kind == CHAT_TURN_KIND => {
                    turns_out.push((turn, entry.record_id.clone()));
                }
                _ => continue,
            }
        }
        turns_out
    };

    let keyphrase_turns: Vec<(ChatTurn, String)> = new_turns
        .iter()
        .filter(|(turn, _)| turn.timestamp.as_str() > chat_cursor.as_str())
        .cloned()
        .collect();
    let keyphrase_candidates: Vec<Candidate> = keyphrase_turns
        .iter()
        .flat_map(|(turn, record_id)| {
            deterministic_candidates(turn)
                .into_iter()
                .map(|mut candidate| {
                    candidate.source_record_id = record_id.clone();
                    candidate
                })
                .collect::<Vec<_>>()
        })
        .collect();
    // Examine a bounded window from the model lane's cursor. Literal-output
    // probes are omitted before inference, but still count as examined so
    // they cannot be rescanned forever or inflate every future prompt.
    let (model_turns, model_window_max, model_window_only_suppressed) =
        assistant_model_turn_window(&new_turns, &model_cursor);
    let max_model_turn_at = if model_window_only_suppressed {
        // No model work is needed for a window made only of exact-output
        // checks. Persist this cursor with the normal sweep transaction.
        runtime
            .cursors
            .insert("chat_turn_model".to_string(), model_window_max);
        String::new()
    } else {
        // If inference runs successfully, consume the whole examined window,
        // including the probes deliberately omitted from its prompt.
        model_window_max
    };

    // Connector cadence: refresh reads at most every Nth tick (tick counts
    // monotonic sweeps and is incremented in phase 3 — tick 0 refreshes
    // right away so a fresh install shows connected state immediately).
    // A manual refresh (assistant_derive_now) forces the next sweep onto the
    // connector path even off cadence — consumed exactly once.
    let mut connector_due = runtime.tick.is_multiple_of(CONNECTOR_SWEEP_EVERY_N_TICKS);
    {
        let mut mem = match inner.lock() {
            Ok(m) => m,
            Err(poisoned) => poisoned.into_inner(),
        };
        if std::mem::take(&mut mem.force_connector) {
            connector_due = true;
        }
    }
    let max_chat_turn_at = keyphrase_turns
        .iter()
        .map(|(turn, _)| turn.timestamp.clone())
        .max()
        .unwrap_or_default();
    PhaseOneExit::Proceed(Box::new(PhaseOne {
        status,
        runtime,
        keyphrase_candidates,
        model_turns,
        connector_due,
        max_chat_turn_at,
        max_model_turn_at,
        vault_root,
    }))
}

// `Complete` is deliberately wide (the sweep's whole write-phase result);
// boxing it would restructure the phase plumbing for a layout-only gain in a
// private enum, so the size imbalance is accepted with cause noted.
#[allow(clippy::large_enum_variant)]
enum PhaseThreeExit {
    /// Vault locked between phases: batch discarded, cursors unchanged.
    LockedMidSweep(AssistantStatus),
    /// Disabled, paused, or source identity changed before the first write.
    Stopped,
    #[allow(clippy::large_enum_variant)]
    Complete {
        counts: TaskCounts,
        /// Freshly saved items of THIS sweep (the Noted-chip payload).
        added: Vec<AssistantTask>,
        alert_events: Vec<AssistantTask>,
        runtime: AssistantRuntime,
        skipped: Vec<String>,
        model_note: Option<String>,
        connector_note: Option<String>,
        runtime_save_err: Option<String>,
        /// WhatsApp message ids the committed batch consumed (released from
        /// the watcher inbox by the caller — not before this returns).
        wa_commit: Vec<String>,
        /// The connector digest to dispatch (None when nothing was fresh).
        digest_alert: Option<DigestAlert>,
    },
}

/// Phase 3 — SYNCHRONOUS write section under the vault mutex: candidate
/// upserts (never-revive + dedup), calendar sync, reminder flips, cursor
/// advance, retry counters, runtime save. No awaits — the MutexGuard never
/// enters an async generator.
#[allow(clippy::too_many_arguments)]
fn apply_phase_three(
    epoch: &SweepEpoch<'_>,
    vault_arc: Arc<std::sync::Mutex<Option<Vault>>>,
    mut runtime: AssistantRuntime,
    keyphrase_candidates: Vec<Candidate>,
    model_candidates: Vec<Candidate>,
    connector: ConnectorData,
    model_ran: bool,
    max_chat_turn_at: String,
    max_model_turn_at: String,
    model_note: Option<String>,
    connector_note: Option<String>,
    tag_drops: Vec<String>,
    model_status_now: String,
    // Connector-digest lane (2026-10-23): the computed fresh items + the
    // seen-set updates they leave behind (phase 2's pure result; phase 3
    // persists the cursors ONLY on a committed batch and returns the alert
    // payload for the caller to dispatch after the status event).
    digest: DigestResult,
    // Website-connection watch lane (2026-10-31): the passive probe's status
    // transitions for the user's registered connections (phase 2 result).
    watch: crate::web_connections::WebWatchReport,
) -> PhaseThreeExit {
    let mut guard = match vault_arc.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let vault = match guard.as_mut().filter(|vault| vault.master_key().is_some()) {
        Some(vault) => vault,
        None => {
            drop(guard);
            let mut status = AssistantStatus {
                model_status: model_status_now,
                ..Default::default()
            };
            status.enabled = runtime.enabled;
            status.paused = runtime.paused;
            status.last_sweep = runtime.last_sweep.clone();
            status.sweeps = runtime.sweeps;
            status.last_note =
                Some("vault locked mid-sweep; batch discarded, cursor unchanged".to_string());
            return PhaseThreeExit::LockedMidSweep(status);
        }
    };
    let vault_root = vault.vault_root().to_path_buf();

    // The phase-one snapshot may include a pending model-probe cursor.
    // Refresh owner-controlled fields without dropping that cursor. Use the
    // read-only loader: even duplicate cleanup must wait on a stopped sweep.
    let disk = get_assistant_runtime(&vault_root, vault);
    if !epoch.current()
        || !disk.enabled
        || disk.paused
        || (!runtime.record_id.is_empty() && disk.record_id != runtime.record_id)
        || (!connector.wa.is_empty()
            && (disk.wa_me != runtime.wa_me
                || disk.wa_session_b64.is_some() != runtime.wa_session_b64.is_some()))
    {
        // Never publish a mixed model batch from a superseded WA account.
        return PhaseThreeExit::Stopped;
    }
    crate::daily_review::preserve_review(&mut runtime, &disk);
    runtime.record_id = disk.record_id;
    runtime.prefs = disk.prefs;
    runtime.enabled = disk.enabled;
    runtime.paused = disk.paused;
    runtime.wa_session_b64 = disk.wa_session_b64;
    runtime.wa_me = disk.wa_me;

    runtime.tick = runtime.tick.wrapping_add(1);
    runtime.last_sweep = Some(now_iso());
    runtime.sweeps += 1;

    let mut added: Vec<AssistantTask> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();
    for note in &tag_drops {
        skipped.push(note.clone());
    }

    // Re-read after inference: the owner may have added or completed items.
    let existing = list_assistant_tasks(&vault_root, vault);
    // Merge both derivation lanes, cap the batch, then upsert against the
    // full existing task set (never-revive + dedup; brief §5).
    let mut all_candidates = merge_candidates(model_candidates, keyphrase_candidates);
    if all_candidates.len() > MAX_NEW_TASKS_PER_SWEEP {
        all_candidates.truncate(MAX_NEW_TASKS_PER_SWEEP);
        skipped.push("derivation cap reached; extra candidates dropped this sweep".to_string());
    }
    let mut model_note = model_note;
    let mut derivation_saved = true;
    for candidate in &all_candidates {
        let existing_titles: Vec<&AssistantTask> = existing.iter().chain(added.iter()).collect();
        if let Some(reason) = skip_reason(candidate, &existing_titles) {
            skipped.push(reason);
            continue;
        }
        let mut task = task_from_candidate(candidate, now_iso());
        match save_assistant_task(vault, &mut task) {
            Ok(()) => added.push(task),
            Err(err) => {
                // Mixed-source batch: keep both derivation cursors and inbox
                // pending. Successfully saved tasks deduplicate on replay.
                derivation_saved = false;
                if model_note.is_none() {
                    model_note = Some(err);
                }
            }
        }
    }

    // Calendar sync upsert (deterministic, no inference): update-or-create
    // Synced deadline items; a rescheduled event updates its item without
    // touching the item's state (Done stays Done — no resurrection).
    let sync_result = sync_calendar_events(vault, &connector.events);
    for reason in &sync_result.skipped {
        skipped.push(reason.clone());
    }
    for task in sync_result.added {
        added.push(task);
    }

    // Reminder dispatch (no model, records only): snooze wake-ups + alert
    // windows, then one alert event per affected item.
    let mut alert_events: Vec<AssistantTask> = Vec::new();
    let current_tasks = list_assistant_tasks(&vault_root, vault);
    // Decide under the write lock, AFTER calendar edits. A pre-inference
    // Wake could otherwise resurrect a completed or re-snoozed reminder.
    for (task_id, action) in compute_reminder_actions(&current_tasks, &runtime.prefs) {
        let Some(found) = current_tasks.iter().find(|task| task.id == task_id) else {
            continue;
        };
        let mut task = found.clone();
        apply_reminder_action(&mut task, action, &runtime.prefs);
        if save_assistant_task(vault, &mut task).is_ok() {
            alert_events.push(task);
        }
    }

    // Website-connection watch sync (2026-10-31, deterministic — no model):
    // a signed-out flip records a reconnect item; a signed-back-in flip
    // resolves it. Flips on monitoring-enabled connections alert ONCE
    // through the reminder alert path (quiet hours + hourly cap enforced
    // there) — only for items created THIS sweep, never repeats.
    let web_sync = sync_web_watch(vault, &watch.events);
    for reason in &web_sync.resolved {
        skipped.push(reason.clone());
    }
    for reason in &web_sync.skipped {
        skipped.push(reason.clone());
    }
    let mut web_alert_tasks: Vec<AssistantTask> = Vec::new();
    for event in &watch.events {
        let reconnect_flip = matches!(
            event.to_status,
            crate::web_connections::ConnStatus::ReconnectRequired
        );
        if !reconnect_flip || !event.monitoring_enabled {
            continue;
        }
        if let Some(task) = web_sync.added.iter().find(|task| {
            task.evidence.iter().any(|e| {
                e.source == WEB_EVIDENCE_SOURCE
                    && e.source_id.as_deref() == Some(event.connection_id.as_str())
            })
        }) {
            web_alert_tasks.push(task.clone());
        }
    }
    alert_events.extend(web_alert_tasks);
    for task in &web_sync.added {
        added.push(task.clone());
    }

    // Advance derivation cursors only after candidate writes succeeded;
    // model consumption also requires a successful pass.
    if derivation_saved && !max_chat_turn_at.is_empty() {
        runtime
            .cursors
            .insert("chat_turn".to_string(), max_chat_turn_at);
    }
    if derivation_saved && model_ran && !max_model_turn_at.is_empty() {
        runtime
            .cursors
            .insert("chat_turn_model".to_string(), max_model_turn_at);
    }
    // WhatsApp batch: the cursor advances ONLY after a model pass consumed
    // the lines (same discipline as the chat AI lane) — and the bridge's
    // inbox copy is released through `wa_commit` BELOW, on Complete only, so
    // a locked-vault mid-sweep leaves every message pending. At-least-once:
    // title/source dedup and the never-revive rule absorb re-delivery.
    let mut wa_commit: Vec<String> = Vec::new();
    // Recent-inbound log freshness (2026-11-13 P0): the log records what the
    // watcher saw on EVERY sweep that saw messages — not only when a model
    // pass consumed the batch. The derivation cursor still advances only
    // after a model pass (unchanged below); uncommitted batches re-deliver
    // next sweep and the exact-line dedup inside push_wa_recent_lines keeps
    // the log duplicate-free (the same data, still redacted, still capped).
    if !connector.wa.is_empty() {
        push_wa_recent_lines(&mut runtime, &connector.wa);
    }
    if derivation_saved && model_ran && !connector.wa.is_empty() {
        if let Some(max_ts) = connector
            .wa
            .iter()
            .map(|message| message.ts.as_str())
            .filter(|ts| !ts.is_empty())
            .max()
        {
            runtime
                .cursors
                .insert("whatsapp".to_string(), max_ts.to_string());
        }
        // Recent-inbound log for whatsapp.recent (2026-11-04): the consumed
        // messages ride the runtime record (redacted, capped), so a chat ask
        // can read what the watcher saw LONG after the sweep drained the
        // bridge inbox.
        wa_commit = connector
            .wa
            .iter()
            .map(|message| message.id.clone())
            .collect();
    }
    if model_note.is_some() {
        let count = runtime.retries.get("model_derive").copied().unwrap_or(0) + 1;
        runtime.retries.insert("model_derive".to_string(), count);
    } else {
        runtime.retries.insert("model_derive".to_string(), 0);
    }
    // Digest cursors (2026-10-23): the seen-sets persist ONLY on a committed
    // batch — a locked-vault mid-sweep leaves the whole runtime untouched
    // (the same discipline as derivation cursors) and fresh items are
    // computed again (re-notified) next sweep. Per source, a cursor is
    // written only when that source had fresh items (empty → nothing new).
    // The alert payload is returned, not dispatched here: callers dispatch
    // AFTER the vault lock is dropped (notifications never hold the vault
    // mutex — same shape as the reminder alerts).
    let mut digest_alert = if !digest.is_empty() {
        if !digest.seen_email.is_empty() {
            runtime.cursors.insert(
                DIGEST_EMAIL_CURSOR_KEY.to_string(),
                digest.seen_email.clone(),
            );
        }
        if !digest.seen_wa.is_empty() {
            runtime
                .cursors
                .insert(DIGEST_WA_CURSOR_KEY.to_string(), digest.seen_wa.clone());
        }
        Some(DigestAlert {
            id: format!("digest-sweep-{}", runtime.sweeps),
            mail_count: digest.email.len(),
            mail_lines: digest_lines(&digest.email),
            wa_count: digest.wa.len(),
            wa_lines: digest_lines(&digest.wa),
            at: runtime.last_sweep.clone().unwrap_or_else(now_iso),
        })
    } else {
        None
    };
    runtime.last_note = Some(clip(
        &build_sweep_note(
            &model_note,
            &connector_note,
            &skipped,
            added.len(),
            sync_result.updated,
        ),
        300,
    ));

    let runtime_save_err = save_assistant_runtime(vault, &mut runtime).err();
    if runtime_save_err.is_some() {
        // No durable cursor: leave the watcher inbox pending for retry.
        wa_commit.clear();
        digest_alert = None; // Uncommitted seen-set: retry instead of notifying twice.
    }
    let counts = count_tasks(&vault_root, vault);

    drop(guard);

    PhaseThreeExit::Complete {
        counts,
        added,
        alert_events,
        runtime,
        skipped,
        model_note,
        connector_note,
        runtime_save_err,
        wa_commit,
        digest_alert,
    }
}

// ---------------------------------------------------------------------------
// Reminders (alert once; snooze re-arms; no repeated alerts, brief §3)
// ---------------------------------------------------------------------------

pub enum ReminderAction {
    /// Snooze expired → flip back to Task and alert.
    Wake,
    /// Timed item reached its alert window → alert once.
    Alert,
}

fn apply_reminder_action(task: &mut AssistantTask, action: ReminderAction, prefs: &AlertPrefs) {
    let now = now_iso();
    if matches!(action, ReminderAction::Wake) {
        task.state = TaskState::Task;
        task.snooze_until = None;
    }
    // Wake itself dispatches an alert. Consume an already-due window so
    // the next tick won't immediately dispatch another for the same item.
    // A future deadline outside this window retains its own alert.
    if matches!(action, ReminderAction::Alert)
        || !compute_reminder_actions(std::slice::from_ref(task), prefs).is_empty()
    {
        task.alerted_at = Some(now.clone());
    }
    task.updated_at = now;
}

/// Compute the reminder actions from the current record set (pure fn —
/// unit-tested). Alert rule: due is within the lead window (now ≥ due −
/// lead) but no older than 7 days, and not yet alerted.
pub fn compute_reminder_actions(
    tasks: &[AssistantTask],
    prefs: &AlertPrefs,
) -> Vec<(String, ReminderAction)> {
    let now = chrono::Utc::now();
    let lead = chrono::Duration::minutes(prefs.alert_lead_minutes as i64);
    let stale_floor = chrono::Duration::days(7);
    let mut out = Vec::new();
    for task in tasks {
        match task.state {
            TaskState::Snoozed => {
                if let Some(until) = &task.snooze_until {
                    if let Ok(at) = chrono::DateTime::parse_from_rfc3339(until) {
                        if at.with_timezone(&chrono::Utc) <= now {
                            out.push((task.id.clone(), ReminderAction::Wake));
                        }
                    }
                }
            }
            TaskState::Task => {
                if task.alerted_at.is_some() {
                    continue; // no repeated alerts
                }
                let Some(due) = &task.due else { continue };
                let Ok(due_at) = chrono::DateTime::parse_from_rfc3339(due) else {
                    continue;
                };
                let due_utc = due_at.with_timezone(&chrono::Utc);
                let delta = due_utc.signed_duration_since(now);
                if delta <= lead && (-delta) < stale_floor {
                    out.push((task.id.clone(), ReminderAction::Alert));
                }
            }
            TaskState::Done | TaskState::Cancelled => {}
        }
    }
    out
}

/// True when the current local time sits inside the quiet-hours window
/// (handles the midnight span). Pure fn — unit-tested.
pub fn quiet_hours_active(prefs: &AlertPrefs) -> bool {
    let (Some(from), Some(until)) = (&prefs.quiet_from, &prefs.quiet_until) else {
        return false;
    };
    let Some((h1, m1)) = parse_hhmm(from) else {
        return false;
    };
    let Some((h2, m2)) = parse_hhmm(until) else {
        return false;
    };
    let now = chrono::Local::now();
    let cur = now.hour() * 60 + now.minute();
    let from = h1 * 60 + m1;
    let until = h2 * 60 + m2;
    in_quiet_window(cur, from, until)
}

fn in_quiet_window(cur: u32, from: u32, until: u32) -> bool {
    if from <= until {
        cur >= from && cur < until
    } else {
        cur >= from || cur < until // spans midnight
    }
}

// Keep reading legacy hour-only preferences, but never write a malformed
// or ambiguous new daily-review time (e.g. a pasted timestamp with seconds).
fn valid_review_time(s: &str) -> bool {
    s.len() == 5
        && s.as_bytes()[2] == b':'
        && s.bytes()
            .enumerate()
            .all(|(i, b)| i == 2 || b.is_ascii_digit())
        && parse_hhmm(s).is_some()
}

pub(crate) fn parse_hhmm(s: &str) -> Option<(u32, u32)> {
    let mut parts = s.split(':');
    let h = parts.next()?.trim().parse::<u32>().ok()?;
    let m = parts.next().unwrap_or("0").trim().parse::<u32>().ok()?;
    if parts.next().is_some() || h > 23 || m > 59 {
        return None;
    }
    Some((h, m))
}

/// Max-per-hour suppression (stateful part lives in the in-memory mirror).
fn alert_rate_ok(state: &tauri::State<'_, AssistantState>, max: u32) -> bool {
    let mut mem = match state.inner.lock() {
        Ok(m) => m,
        Err(poisoned) => poisoned.into_inner(),
    };
    let now = chrono::Utc::now();
    mem.alert_times
        .retain(|t| now.signed_duration_since(*t).num_hours() < 1);
    if mem.alert_times.len() as u32 >= max {
        // Honest suppression accounting (2026-11-04): the panel/status can
        // now SHOW why an item stayed silent instead of silently holding it.
        mem.suppressed_alerts = mem.suppressed_alerts.saturating_add(1);
        return false;
    }
    mem.alert_times.push(now);
    true
}

/// Human heading for one category — used by the notification fallback only.
fn category_heading(category: &str) -> &'static str {
    match category {
        "call" => "Call to make",
        "reply" => "Reply / follow-up",
        "deadline" => "Deadline",
        _ => "Important item",
    }
}

// Recheck the exact committed record between notifications. A pause, lock
// or prefs edit can land after phase three; never notify under the vault lock.
fn live_alert_prefs(
    state: &AssistantState,
    runtime_id: &str,
    queued: Option<&AssistantTask>,
) -> Option<AlertPrefs> {
    let guard = state.vault.lock().ok()?;
    let vault = guard.as_ref().filter(|v| v.master_key().is_some())?;
    if let Some(task) = queued {
        // A stale popup can prompt the owner to act on an already finished,
        // dismissed, rescheduled or snoozed task. Fail closed on read errors.
        let current = read_item(vault, &task.id).ok()?;
        if current.state != TaskState::Task
            || current.updated_at != task.updated_at
            || current.due != task.due
            || current.title != task.title
        {
            return None;
        }
    }
    let (record, bytes) = vault.read_record(runtime_id).ok()?;
    if record.tombstone || record.record_type != RecordType::ContextSnapshot {
        return None;
    }
    let runtime: AssistantRuntime = serde_json::from_slice(&bytes).ok()?;
    (runtime.kind == ASSISTANT_RUNTIME_KIND && runtime.enabled && !runtime.paused)
        .then_some(runtime.prefs)
}

/// Emit one alert (payload carries title-class info only; the popup and
/// quiet-hours logic decide rendering). With the popup disabled (brief §3
/// disable option) the alert goes to the native Windows notification
/// instead — TITLE-CLASS content only: category heading + item title; never
/// the evidence snippet or any record body.
fn dispatch_alert(
    app: &AppHandle,
    task: &AssistantTask,
    state: &tauri::State<'_, AssistantState>,
    runtime_id: &str,
) {
    let Some(prefs) = live_alert_prefs(state.inner(), runtime_id, Some(task)) else {
        return;
    };
    if quiet_hours_active(&prefs) {
        return; // quiet hours suppress popup/notification alerts (§3); the panel still lists the item
    }
    if !alert_rate_ok(state, prefs.max_alerts_per_hour) {
        return; // hourly cap reached; the panel still lists the item
    }
    if !prefs.popup_enabled {
        use tauri_plugin_notification::NotificationExt;
        let _ = app
            .notification()
            .builder()
            .title(format!("UnoOne — {}", category_heading(&task.category)))
            .body(&task.title)
            .show();
        return;
    }
    emit(
        app,
        "assistant-alert",
        serde_json::json!({
            "id": task.id,
            "category": task.category,
            "title": task.title,
            "due": task.due,
            "due_kind": task.due_kind,
            "evidence_snippet": task.evidence.first().map(|e| e.snippet.clone()),
        }),
    );
}

/// Dispatch ONE connector-digest alert (2026-10-23) through the SAME gates
/// as the reminder alerts — quiet hours, hourly cap (a digest counts as one
/// notch of the budget), popup-vs-native choice from the persisted prefs.
///
/// Channels:
/// - popup ON → the `assistant-digest` event (frontend raises the floating
///   popup and renders the digest card; Open lands on the Assistant panel).
/// - popup OFF → the native Windows notification, TITLE-CLASS only: the
///   counts headline plus (when there is mail) the FIRST mail line's
///   subject — never a message body, never a snippet.
///
/// Inside quiet hours the digest is skipped entirely (its items are still
/// visible in the panel; the seen-set was already persisted — see the
/// phase-3 note — so items never burst out at morning either).
fn dispatch_digest(
    app: &AppHandle,
    state: &tauri::State<'_, AssistantState>,
    alert: &DigestAlert,
    runtime_id: &str,
) {
    let Some(prefs) = live_alert_prefs(state.inner(), runtime_id, None) else {
        return;
    };
    if quiet_hours_active(&prefs) {
        return; // quiet hours suppress the digest notification (§3)
    }
    if !alert_rate_ok(state, prefs.max_alerts_per_hour) {
        return; // hourly cap reached; the panel/status still carries the items
    }
    if prefs.popup_enabled {
        emit(app, "assistant-digest", alert);
        return;
    }
    use tauri_plugin_notification::NotificationExt;
    let mut body = format!(
        "{} new mail · {} new WhatsApp message{}",
        alert.mail_count,
        alert.wa_count,
        if alert.wa_count == 1 { "" } else { "s" }
    );
    if let Some(first) = alert.mail_lines.first() {
        body.push_str(&format!("\n{}", first));
    }
    let _ = app
        .notification()
        .builder()
        .title("UnoOne — new updates")
        .body(&body)
        .show();
}

// ---------------------------------------------------------------------------
// Emission helpers
// ---------------------------------------------------------------------------

fn emit_status(app: &AppHandle, status: &AssistantStatus) {
    emit(
        app,
        "assistant-status-changed",
        serde_json::to_value(status).unwrap_or_default(),
    );
}

fn emit<Payload: Serialize + Clone>(app: &AppHandle, event: &str, payload: Payload) {
    let _ = app.emit(event, payload);
}

// ---------------------------------------------------------------------------
// Tests — house pattern (Vault::create + open + unlock, isolated tmp vault).
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Connector data + sweep (read-only Gmail/calendar reads; brief §4/§6)
// ---------------------------------------------------------------------------

/// One unread email subject line (bounded set; subjects/snippets only — the
/// assistant never reads full bodies in v1).
#[derive(Debug, Clone, Default)]
pub struct UnreadEmail {
    pub id: String,
    pub subject: String,
    pub from: String,
    pub snippet: String,
}

/// One upcoming calendar event (bounded window; id/summary/start only —
/// the same evidence-shape discipline as the mail lane).
#[derive(Debug, Clone, Default)]
pub struct CalEvent {
    pub id: String,
    pub summary: String,
    pub start: String,
}

/// One incoming WhatsApp message read by the read-only watcher (brief
/// whatsapp_bridge.rs: inbound text only, own traffic and broadcasts never
/// enter; key-shape redaction happens before any line leaves the module).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WaMessage {
    /// Watcher-unique dedupe/cursor id: "wa:<chat-jid-clip>:<message-key-id>".
    pub id: String,
    /// The chat's Jid (clipped; individual chats only, never @g.us groups… v1
    /// reads individual chats; groups surface later only if the owner asks).
    pub chat: String,
    /// The sender's pushName, when WhatsApp provides one.
    pub name: String,
    /// ISO-8601 UTC when the message was sent (same format family as every
    /// other cursor value: lexicographic compare is monotonic).
    pub ts: String,
    /// The message text (clipped by the bridge; redacted on prompt build).
    pub text: String,
}

/// What one connector refresh produced.
#[derive(Debug, Clone, Default)]
pub struct ConnectorData {
    pub connected: bool,
    pub note: Option<String>,
    pub unread: Vec<UnreadEmail>,
    pub unread_error: bool,
    pub events: Vec<CalEvent>,
    pub events_error: bool,
    /// Inbound WhatsApp messages pending derivation this sweep (read-only
    /// watcher; drained with the same at-least-once cursor discipline —
    /// the cursor advances only after the model pass actually consumed them).
    pub wa: Vec<WaMessage>,
}

impl ConnectorData {
    /// The clipped subject lines riding the one bounded derivation prompt.
    pub fn unread_lines(&self) -> Vec<String> {
        self.unread
            .iter()
            .filter(|email| !email.subject.is_empty() || !email.snippet.is_empty())
            .map(|email| {
                let mut line = String::new();
                if !email.subject.is_empty() {
                    line.push_str(&email.subject);
                }
                if !email.from.is_empty() {
                    line.push_str(&format!(" — from {}", email.from));
                }
                if !email.snippet.is_empty() {
                    line.push_str(&format!(" — {}", clip(&email.snippet, 120)));
                }
                clip(&line, 200)
            })
            .collect()
    }

    /// The clipped WhatsApp message lines riding the same bounded derivation
    /// prompt (separate [W…] tag family; redacted HERE so no credential shape
    /// travels toward the model even via a personal message).
    pub fn wa_lines(&self) -> Vec<String> {
        self.wa
            .iter()
            .filter(|message| !message.text.is_empty())
            .map(|message| {
                let who = if message.name.is_empty() {
                    clip(&message.chat, 28)
                } else {
                    clip(&message.name, 40)
                };
                clip(
                    &format!("WhatsApp · {} — {}", who, redact_key_shapes(&message.text)),
                    220,
                )
            })
            .collect()
    }
}

/// Preserve the independently collected WhatsApp watcher batch while
/// replacing mail/calendar data with the latest scheduled provider refresh.
fn merge_connector_refresh_preserving_whatsapp(
    mut refreshed: ConnectorData,
    whatsapp: Vec<WaMessage>,
) -> ConnectorData {
    refreshed.wa = whatsapp;
    refreshed
}

// ---------------------------------------------------------------------------
// Connector digest (2026-10-23 — phase-1 of the owner's persistent-bot ask
// "a cron job that updates us on mails, whatsapps etc"): the sweep already
// IS the cron; what was missing is the heads-up itself. Until today a fresh
// unread mail or WhatsApp message only surfaced when (or if) the bounded
// model pass decided it was reminder-worthy. Now every connector refresh
// ALSO computes the items the owner has never been told about (a persisted
// seen-id set in the runtime record's cursors map) and dispatches ONE digest
// alert through the SAME alert path — quiet hours, hourly cap and the
// popup/native choice all reuse the existing gates. Title-class content
// only: subject+from for mail, name+redacted first words for WhatsApp — the
// same notification privacy discipline as dispatch_alert, never a snippet.
// READ-only, like every connector lane; nothing is replied to or sent.
// ---------------------------------------------------------------------------

/// One fresh item destined for the digest alert (title-class line only).
#[derive(Debug, Clone, PartialEq)]
pub struct DigestItem {
    pub id: String,
    pub line: String,
}

/// Pure result of one digest computation: fresh items + the seen-set they
/// leave behind (the caller commits the seen-set ONLY when the sweep batch
/// commits — a locked-vault mid-sweep re-derives it honestly next sweep).
#[derive(Debug, Clone, Default)]
pub struct DigestResult {
    /// Fresh email items (never notified before).
    pub email: Vec<DigestItem>,
    /// Fresh WhatsApp items (never notified before).
    pub wa: Vec<DigestItem>,
    /// The updated seen-sets (comma-joined into the cursors map by the
    /// caller; capped via [`MAX_DIGEST_SEEN_IDS`]).
    pub seen_email: String,
    pub seen_wa: String,
}

impl DigestResult {
    /// True when this sweep has anything the owner has not been told about.
    pub fn is_empty(&self) -> bool {
        self.email.is_empty() && self.wa.is_empty()
    }
}

/// Pure fn — unit-tested. Emails the seen-set has not absorbed yet. Fetch
/// failures defer the mail lane; defensively ignore any id-less input.
/// Subjects with no subject AND no from are skipped (junk rows carry no
/// title-class content).
pub fn fresh_email_digest(emails: &[UnreadEmail], seen: &str) -> DigestResult {
    let seen_ids = seen_ids_of(seen);
    let mut email = Vec::new();
    let mut fresh_ids = Vec::new();
    for mail in emails {
        if mail.id.is_empty() || seen_ids.contains(&mail.id) {
            continue;
        }
        if mail.subject.trim().is_empty() && mail.from.trim().is_empty() {
            continue;
        }
        let mut line = mail.subject.trim().to_string();
        if !mail.from.trim().is_empty() {
            if !line.is_empty() {
                line.push_str(" — ");
            }
            line.push_str(mail.from.trim());
        }
        if line.is_empty() {
            continue;
        }
        fresh_ids.push(mail.id.clone());
        email.push(DigestItem {
            id: mail.id.clone(),
            line: clip(&line, 160),
        });
    }
    DigestResult {
        seen_email: join_seen_set(&fresh_ids, &seen_ids),
        email,
        ..Default::default()
    }
}

/// Pure fn — unit-tested. WhatsApp messages never seen in a digest yet. The
/// redaction is applied HERE (the same `redact_key_shapes` the derivation
/// prompt uses) so no credential shape ever rides a notification either.
pub fn fresh_wa_digest(messages: &[WaMessage], seen: &str) -> DigestResult {
    let seen_ids = seen_ids_of(seen);
    let mut wa = Vec::new();
    let mut fresh_ids = Vec::new();
    for message in messages {
        if message.id.is_empty() || seen_ids.contains(&message.id) {
            continue;
        }
        if message.text.trim().is_empty() {
            continue;
        }
        let who = if message.name.is_empty() {
            clip(&message.chat, 28)
        } else {
            clip(&message.name, 40)
        };
        fresh_ids.push(message.id.clone());
        wa.push(DigestItem {
            id: message.id.clone(),
            line: clip(
                &format!("{} — {}", who, redact_key_shapes(message.text.trim())),
                160,
            ),
        });
    }
    DigestResult {
        seen_wa: join_seen_set(&fresh_ids, &seen_ids),
        wa,
        ..Default::default()
    }
}

/// Parse the comma-joined seen-set stored in the cursors map. An old record
/// simply has no such key (empty set) — tolerant reader, brief §5.
pub fn seen_ids_of(cursor: &str) -> Vec<String> {
    cursor
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .collect()
}

/// Build the joined cursor value for the updated seen-set: old ids kept in
/// insertion order, fresh ids appended, the whole set capped at
/// [`MAX_DIGEST_SEEN_IDS`] from the FRONT (oldest dropped first).
fn join_seen_set(fresh: &[String], old: &[String]) -> String {
    let mut combined: Vec<&String> = old.iter().chain(fresh.iter()).collect();
    if combined.len() > MAX_DIGEST_SEEN_IDS {
        let drop = combined.len() - MAX_DIGEST_SEEN_IDS;
        combined.drain(..drop);
    }
    let mut out = String::new();
    for (i, id) in combined.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(id);
    }
    out
}

/// The wire payload of `assistant-digest` (frontend: AssistantPopup digest
/// card + App.tsx popup raise, mirroring the alert plumbing).
#[derive(Debug, Clone, Serialize)]
pub struct DigestAlert {
    /// Stable per-alert id (per-sweep) for popup bookkeeping.
    pub id: String,
    pub mail_count: usize,
    /// Title-class lines (subject — from), capped at [`DIGEST_MAX_LINES`].
    pub mail_lines: Vec<String>,
    pub wa_count: usize,
    /// "who — redacted text" lines, capped at [`DIGEST_MAX_LINES`].
    pub wa_lines: Vec<String>,
    pub at: String,
}

/// Compress one source's fresh items into the alert payload's bounded list.
fn digest_lines(items: &[DigestItem]) -> Vec<String> {
    items
        .iter()
        .take(DIGEST_MAX_LINES)
        .map(|item| item.line.clone())
        .collect()
}
/// Read gate for the email-fetch (`true` = connector IO may happen): an
/// ACTIVE chat run wins, full stop — `chat_runs_active == 0` is the gate.
/// The model-status is informational only (a stale run can outlive a
/// crashed model). While a run is active the fetch is skipped: an
/// interactive turn must never wait behind connector traffic (brief §4,
/// "interactive wins"). DERIVATION keeps its own stricter gate
/// (`model_free`) — the digest, unlike the fetch, has no model dependency.
fn email_fetch_allowed(_model_status_now: &str, chat_runs_active: usize) -> bool {
    chat_runs_active == 0
}

/// One bounded connector refresh — READ-only (upcoming events in the next
/// 7-day window + Gmail unread search). Runs in its own spawn_blocking
/// vault-lock cycle exactly like the provider read lane (providers.rs): the
/// mutex is held across provider IO, which IS the session guard here — an
/// emergency vault lock has to wait for this critical section, so tokens
/// cannot outlive the check. Never writes to any inbox/calendar (brief §8);
/// never includes tokens in anything surfaced.
/// 2026-10-23 digest change (owner persistent-bot ask): the unread fetch now
/// ALSO serves the digest when the derivation lane cannot run (e.g. model
/// unloaded) — the caller gates this call on email_fetch_allowed (never
/// while a chat run holds the lane), so the added traffic never contends
/// with an interactive turn.
async fn connector_sweep(
    _app: &AppHandle,
    state: &tauri::State<'_, AssistantState>,
    allow_email: bool,
) -> ConnectorData {
    let vault_arc = Arc::clone(&state.vault);
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<ConnectorData, String> {
        let mut guard = vault_arc
            .lock()
            .map_err(|_| "Vault mutex poisoned".to_string())?;
        let vault = guard
            .as_mut()
            .filter(|vault| vault.master_key().is_some())
            .ok_or("vault locked; connector reads paused")?;
        let mut local = store::load(vault)?;
        if local.config.is_none() || local.tokens.is_none() {
            return Ok(ConnectorData {
                connected: false,
                note: Some("no account connected; connect from Settings".to_string()),
                ..Default::default()
            });
        }
        crate::provider_tools::require_read_only(
            local
                .tokens
                .as_ref()
                .ok_or("Account disconnected")?
                .scopes(),
        )?;
        // Holding the vault mutex across the provider IO is the session
        // guard: a vault lock must wait for this block, mirroring the
        // provider lane's epoch-check semantics.
        let check_session = || -> Result<(), String> { Ok(()) };
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "Provider worker unavailable".to_string())?;

        let start = chrono::Utc::now();
        let end = start + chrono::Duration::days(7);
        let start_s = start.to_rfc3339();
        let end_s = end.to_rfc3339();
        let read = rt.block_on(async {
            oauth::refresh(
                local.config.as_ref().ok_or("UNCONFIGURED")?,
                local.tokens.as_mut().ok_or("Connect account first")?,
                adapters::now_ms(),
            )
            .await?;
            let refreshed = local.tokens.as_ref().ok_or("Account disconnected")?;
            crate::provider_tools::require_read_only(refreshed.scopes())?;
            let google = Google::new(refreshed)?.with_session_guard(&check_session);
            let events: Result<serde_json::Value, String> =
                google.events("primary", &start_s, &end_s, None).await;
            let unread: Result<Vec<UnreadEmail>, String> = if allow_email {
                match google.search("INBOX", "is:unread", None).await {
                    Ok(value) => 'mail: {
                        let messages = match value.get("messages") {
                            Some(serde_json::Value::Array(rows)) => rows.as_slice(),
                            // Gmail omits messages for an empty result.
                            None if value.is_object()
                                && value["resultSizeEstimate"].as_u64().unwrap_or(0) == 0 =>
                            {
                                &[]
                            }
                            _ => break 'mail Err("Malformed Gmail search result".to_string()),
                        };
                        let mut out: Vec<UnreadEmail> = Vec::new();
                        for row in messages.iter().take(MAX_EMAIL_MESSAGES_PER_SWEEP) {
                            let Some(id) = row["id"].as_str().filter(|id| !id.trim().is_empty())
                            else {
                                break 'mail Err("Missing Gmail message ID".to_string());
                            };
                            match google.message("INBOX", id).await {
                                Ok(message) => {
                                    let headers: Option<Vec<serde_json::Value>> =
                                        message["payload"]["headers"].as_array().cloned();
                                    let header = |name: &str| -> String {
                                        headers
                                            .as_ref()
                                            .and_then(|h| {
                                                h.iter().find(|h| h["name"].as_str() == Some(name))
                                            })
                                            .and_then(|h| h["value"].as_str())
                                            .unwrap_or("")
                                            .to_string()
                                    };
                                    out.push(UnreadEmail {
                                        id: id.to_string(),
                                        subject: clip(&header("Subject"), 120),
                                        from: clip(&header("From"), 80),
                                        snippet: clip(
                                            message["snippet"].as_str().unwrap_or(""),
                                            160,
                                        ),
                                    });
                                }
                                // A failed fetch invalidates only the mail lane,
                                // not the calendar read or token refresh.
                                Err(err) => break 'mail Err(err),
                            }
                        }
                        Ok(out)
                    }
                    Err(err) => Err(err),
                }
            } else {
                Ok(Vec::new())
            };
            events.map(|events| (events, unread))
        });
        // Persist the (possibly refreshed) tokens regardless of read outcome.
        store::save(vault, &local).map_err(|e| format!("Connector store save failed: {}", e))?;
        let (events_value, unread) = read?;

        let mut data = ConnectorData {
            connected: true,
            note: None,
            ..Default::default()
        };
        // `read?` already unwrapped the outer transport error; a calendar
        // failure at this level propagates to the caller's note (above),
        // while a mail-read failure keeps the calendar data usable.
        data.events = events_value["items"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| {
                        let id = item["id"].as_str()?.to_string();
                        let summary = item["summary"].as_str().unwrap_or("").to_string();
                        let start = item["start"]["dateTime"]
                            .as_str()
                            .or_else(|| item["start"]["date"].as_str())
                            .unwrap_or("")
                            .to_string();
                        if start.is_empty() {
                            None
                        } else {
                            Some(CalEvent { id, summary, start })
                        }
                    })
                    .collect::<Vec<CalEvent>>()
            })
            .unwrap_or_default();
        match unread {
            Ok(unread) => data.unread = unread,
            Err(err) => {
                data.unread_error = true;
                data.note = data.note.or(Some(format!("mail read failed: {}", err)));
            }
        }
        Ok(data)
    })
    .await
    .map_err(|join| format!("connector worker failed: {}", join));

    match result {
        Ok(Ok(data)) => data,
        Ok(Err(err)) => ConnectorData {
            connected: false,
            unread_error: true,
            events_error: true,
            note: Some(err),
            ..Default::default()
        },
        Err(err) => ConnectorData {
            connected: false,
            events_error: true,
            unread_error: true,
            note: Some(err),
            ..Default::default()
        },
    }
}

// ---------------------------------------------------------------------------
// Candidate → record pipeline (never-revive / dedup / anti-invention, §5/§6)
// ---------------------------------------------------------------------------

fn normalize_title(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// The full skip rules. A Done/Cancelled task blocks BOTH a retitled
/// re-derivation of the same source record AND the same title again
/// (never-revive, brief §5); an active task blocks only its own title.
pub fn skip_reason(candidate: &Candidate, existing: &[&AssistantTask]) -> Option<String> {
    if candidate.quote.trim().is_empty() {
        return Some(format!(
            "skip: no supporting quote — \"{}\" not created (anti-invention)",
            candidate.title
        ));
    }
    if normalize_title(&candidate.title).is_empty() {
        return Some("skip: empty title".to_string());
    }
    let title = normalize_title(&candidate.title);
    let tagged_id = candidate.source_record_id.trim();
    for task in existing {
        let same_title = normalize_title(&task.title) == title;
        let same_source = !tagged_id.is_empty()
            && task
                .evidence
                .iter()
                .any(|e| e.source != "user" && e.source_id.as_deref() == Some(tagged_id));
        if matches!(task.state, TaskState::Done | TaskState::Cancelled)
            && (same_title || same_source)
        {
            return Some(format!(
                "skip: \"{}\" was completed or rejected — never revived",
                task.title
            ));
        }
        if matches!(task.state, TaskState::Task | TaskState::Snoozed) && same_title {
            return Some(format!("skip: \"{}\" already exists — dedup", task.title));
        }
    }
    None
}

/// Model candidates first (richer), keyphrase candidates only when no model
/// candidate already carries the normalized title.
pub fn merge_candidates(model: Vec<Candidate>, keyphrase: Vec<Candidate>) -> Vec<Candidate> {
    let mut out = model;
    for candidate in keyphrase {
        let title = normalize_title(&candidate.title);
        if out
            .iter()
            .any(|existing| normalize_title(&existing.title) == title)
        {
            continue;
        }
        out.push(candidate);
    }
    out
}

fn evidence_source_for(candidate: &Candidate) -> String {
    match candidate.src_kind.as_str() {
        "email" => "email".to_string(),
        "calendar" => "calendar".to_string(),
        "whatsapp" => "whatsapp".to_string(),
        _ => "chat_turn".to_string(),
    }
}

fn task_from_candidate(candidate: &Candidate, at: String) -> AssistantTask {
    let evidence = if candidate.quote.trim().is_empty() {
        Vec::new()
    } else {
        vec![Evidence {
            source: evidence_source_for(candidate),
            source_id: if candidate.source_record_id.trim().is_empty() {
                None
            } else {
                Some(candidate.source_record_id.trim().to_string())
            },
            snippet: clip(&candidate.quote, 240),
            at: at.clone(),
        }]
    };
    // Sanity clamp (model lane only): even with the date anchor a model can
    // emit a due date in the distant past — strip it (keep the item shown
    // honestly, no nonsense date, no false alert) instead of persisting it.
    // Never silently "fixes" or moves a forward date.
    let mut due = candidate.due.clone();
    let mut due_kind = candidate.due_kind;
    if candidate.origin == "model" {
        if let Some(raw) = &due {
            // A due with no UTC offset at all is unparseable for the sweep
            // (never alerts, silently) and ambiguous ("9 in the morning"
            // meant the person's morning). Interpret it as the local
            // machine offset — the same anchor time zone the prompt told
            // the model the person lives in. An explicit offset (incl. Z,
            // corrected by prompt instruction) is kept verbatim.
            let explicit = chrono::DateTime::parse_from_rfc3339(raw);
            let parsed = match explicit {
                Ok(parsed) => Some(parsed),
                Err(_) => {
                    let off = chrono::Local::now().offset().to_string();
                    let trial = format!("{}{}", raw.trim_end_matches(['z', 'Z']), off);
                    match chrono::DateTime::parse_from_rfc3339(&trial) {
                        // naive due (no offset at all): interpret the moment
                        // in the person's local zone; keep both an offset in
                        // the stored string and the alert sweep parseable
                        Ok(parsed) => {
                            due = Some(parsed.to_rfc3339());
                            Some(parsed)
                        }
                        Err(_) => None,
                    }
                }
            };
            if let Some(parsed) = parsed {
                if parsed < chrono::Utc::now() - chrono::Duration::days(1) {
                    due = None;
                    due_kind = Some(DueKind::Proposed);
                }
            }
        }
    }
    AssistantTask {
        kind: ASSISTANT_TASK_KIND.to_string(),
        schema: ASSISTANT_TASK_SCHEMA,
        id: String::new(),
        state: TaskState::Task,
        category: candidate.category.clone(),
        title: candidate.title.clone(),
        detail: candidate.detail.clone(),
        why: candidate.why.clone(),
        requested_by: if candidate.origin == "model" {
            "assistant".to_string()
        } else {
            "user".to_string()
        },
        origin: candidate.origin.clone(),
        due,
        due_kind,
        snooze_until: None,
        person: candidate.person.clone(),
        evidence,
        alerted_at: None,
        created_at: at.clone(),
        updated_at: at,
    }
}

/// Resolve the [Tx]/[Ey] tags the model echoed into real record ids /
/// provider ids. An unresolved tag means the item is NOT grounded in a real
/// source record → dropped with an honest skip note (brief §6).
fn resolve_tags(
    candidates: Vec<Candidate>,
    turns: &[(ChatTurn, String)],
    connector: &ConnectorData,
) -> (Vec<Candidate>, Vec<String>) {
    let mut tag_map: std::collections::HashMap<String, (String, String)> = Default::default();
    for (index, (_turn, record_id)) in turns.iter().enumerate() {
        tag_map.insert(
            format!("T{}", index + 1),
            ("chat_turn".to_string(), record_id.clone()),
        );
    }
    for (index, email) in connector.unread.iter().enumerate() {
        tag_map.insert(
            format!("E{}", index + 1),
            ("email".to_string(), email.id.clone()),
        );
    }
    for (index, message) in connector.wa.iter().enumerate() {
        tag_map.insert(
            format!("W{}", index + 1),
            ("whatsapp".to_string(), message.id.clone()),
        );
    }
    let mut kept = Vec::new();
    let mut drops = Vec::new();
    for mut candidate in candidates {
        let tag = candidate.source_record_id.trim().to_string();
        match tag_map.get(&tag) {
            Some((source, source_id)) => {
                candidate.src_kind = source.clone();
                candidate.source_record_id = source_id.clone();
                kept.push(candidate);
            }
            None => drops.push(format!(
                "skip: model item \"{}\" came from an unknown source tag — dropped",
                candidate.title
            )),
        }
    }
    (kept, drops)
}

// ---------------------------------------------------------------------------
// Calendar sync (deterministic, no inference — the events lane)
// ---------------------------------------------------------------------------

struct SyncResult {
    added: Vec<AssistantTask>,
    updated: usize,
    skipped: Vec<String>,
}

/// Upsert Synced deadline items from the connector's upcoming-events window.
/// Matching is BY EVENT ID (evidence source_id) — a rescheduled event
/// updates its item's due/title but never touches the item's STATE, so a
/// Done item stays Done (no resurrection). Idempotent: re-reading the same
/// window rewrites nothing already current.
fn sync_calendar_events(vault: &mut Vault, events: &[CalEvent]) -> SyncResult {
    let mut result = SyncResult {
        added: Vec::new(),
        updated: 0,
        skipped: Vec::new(),
    };
    if events.is_empty() {
        return result;
    }
    let vault_root = vault.vault_root().to_path_buf();
    let existing = list_assistant_tasks(&vault_root, vault);
    let mut seen = std::collections::HashSet::new();
    for event in events {
        if event.id.trim().is_empty() {
            continue;
        }
        let Some(due) = normalize_event_start(&event.start, &mut result.skipped) else {
            continue;
        };
        if !seen.insert(event.id.as_str()) {
            continue; // One scheduled item per provider event, even within this batch.
        }
        let title = if event.summary.trim().is_empty() {
            "(untitled event)".to_string()
        } else {
            clip(event.summary.trim(), 160)
        };
        let existing_task = existing.iter().find(|task| {
            task.origin == "calendar"
                && task.evidence.iter().any(|e| {
                    e.source == "calendar" && e.source_id.as_deref() == Some(event.id.as_str())
                })
        });
        match existing_task {
            Some(task) => {
                let mut updated = task.clone();
                let title_changed = updated.title != title;
                // A timezone representation change is not a new deadline.
                let old_start = updated
                    .due
                    .as_deref()
                    .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok());
                let new_start = chrono::DateTime::parse_from_rfc3339(&due).ok();
                let due_changed = old_start != new_start;
                if !title_changed && !due_changed {
                    continue; // already current
                }
                if title_changed {
                    updated.title = title;
                }
                if due_changed {
                    if matches!(updated.state, TaskState::Task | TaskState::Snoozed)
                        && new_start.is_some_and(|start| start > chrono::Utc::now())
                    {
                        updated.alerted_at = None;
                    }
                    updated.due = Some(due);
                    updated.due_kind = Some(DueKind::Synced);
                }
                match save_assistant_task(vault, &mut updated) {
                    Ok(()) => result.updated += 1,
                    Err(err) => result
                        .skipped
                        .push(format!("calendar-updated failed: {}", err)),
                }
            }
            None => {
                let at = now_iso();
                let mut task = AssistantTask {
                    kind: ASSISTANT_TASK_KIND.to_string(),
                    schema: ASSISTANT_TASK_SCHEMA,
                    id: String::new(),
                    state: TaskState::Task,
                    category: CAT_DEADLINE.to_string(),
                    title,
                    detail: None,
                    why: None,
                    requested_by: "user".to_string(),
                    origin: "calendar".to_string(),
                    due: Some(due),
                    due_kind: Some(DueKind::Synced),
                    snooze_until: None,
                    person: None,
                    evidence: vec![Evidence {
                        source: "calendar".to_string(),
                        source_id: Some(event.id.clone()),
                        snippet: clip(event.summary.trim(), 240),
                        at: at.clone(),
                    }],
                    alerted_at: None,
                    created_at: at.clone(),
                    updated_at: at,
                };
                match save_assistant_task(vault, &mut task) {
                    Ok(()) => result.added.push(task),
                    Err(err) => result.skipped.push(format!("calendar new failed: {}", err)),
                }
            }
        }
    }
    result
}

/// Evidence source tag for the deterministic website-connection watch lane
/// (the same slot "calendar"/"email"/"chat_turn" occupy elsewhere). The
/// source id is the webconn connection id.
pub const WEB_EVIDENCE_SOURCE: &str = "webconn";

/// Deterministic outcome of one watch sync: created reconnect items, human
/// resolution notes, honest skip notes.
#[derive(Debug, Clone, Default)]
struct WebWatchSync {
    added: Vec<AssistantTask>,
    resolved: Vec<String>,
    skipped: Vec<String>,
}

/// Website-connection watch sync (2026-10-31, universal, deterministic — no
/// model, no keyphrases, works for ANY site the user registered):
/// - signed-out flip (→ ReconnectRequired): records ONE "Reconnect to <site>"
///   item per connection. An already-open item dedups; a Done/Cancelled one
///   does NOT block a future flip (a fresh flip means a fresh honest item,
///   unlike the never-revive rule for derived tasks — this lane owns its
///   lifecycle end to end).
/// - signed-back-in flip (→ Connected): resolves any open reconnect item
///   (tombstone — deletion sticks; a later flip records a new item).
///
/// Everything else is a status-only transition (no item, no noise).
fn sync_web_watch(
    vault: &mut Vault,
    events: &[crate::web_connections::WebConnEvent],
) -> WebWatchSync {
    let mut result = WebWatchSync::default();
    if events.is_empty() {
        return result;
    }
    let vault_root = vault.vault_root().to_path_buf();
    let existing = list_assistant_tasks(&vault_root, vault);
    let is_open =
        |task: &AssistantTask| !matches!(task.state, TaskState::Done | TaskState::Cancelled);
    for event in events {
        match &event.to_status {
            crate::web_connections::ConnStatus::ReconnectRequired => {
                let already_open = existing.iter().any(|task| {
                    task.origin == "webconn"
                        && is_open(task)
                        && task.evidence.iter().any(|e| {
                            e.source == WEB_EVIDENCE_SOURCE
                                && e.source_id.as_deref() == Some(event.connection_id.as_str())
                        })
                });
                if already_open {
                    continue; // one open reconnect item per connection
                }
                let at = now_iso();
                let mut task = AssistantTask {
                    kind: ASSISTANT_TASK_KIND.to_string(),
                    schema: ASSISTANT_TASK_SCHEMA,
                    id: String::new(),
                    state: TaskState::Task,
                    category: CAT_IMPORTANT.to_string(),
                    title: format!("Reconnect to {}", clip(&event.display_name, 60)),
                    detail: Some(
                        "Your session on this site looks signed out. Open the site in UnoOne's browser (the connection's Open button) and sign in again; this item resolves itself once you are back in."
                            .to_string(),
                    ),
                    why: Some(
                        "Automatic watch of your registered website connection (a status change was observed on the page the browser already had open — no browsing was performed)."
                            .to_string(),
                    ),
                    requested_by: "user".to_string(),
                    origin: "webconn".to_string(),
                    due: None,
                    due_kind: None,
                    snooze_until: None,
                    person: None,
                    evidence: vec![Evidence {
                        source: WEB_EVIDENCE_SOURCE.to_string(),
                        source_id: Some(event.connection_id.clone()),
                        snippet: clip(
                            event.note.as_deref().unwrap_or("the browser page shows a signed-out screen"),
                            240,
                        ),
                        at: at.clone(),
                    }],
                    alerted_at: None,
                    created_at: at.clone(),
                    updated_at: at,
                };
                match save_assistant_task(vault, &mut task) {
                    Ok(()) => result.added.push(task),
                    Err(err) => result
                        .skipped
                        .push(format!("webconn reconnect task failed: {}", err)),
                }
            }
            crate::web_connections::ConnStatus::Connected => {
                // Signed back in: resolve any open reconnect item for the
                // connection (tombstone = deletion sticks; a future flip
                // records a fresh, honest item).
                for task in existing.iter().filter(|task| {
                    task.origin == "webconn"
                        && task.evidence.iter().any(|e| {
                            e.source == WEB_EVIDENCE_SOURCE
                                && e.source_id.as_deref() == Some(event.connection_id.as_str())
                        })
                }) {
                    match tombstone_assistant_task(vault, &task.id) {
                        Ok(()) => result.resolved.push(format!(
                            "reconnect item resolved — {} is signed back in",
                            clip(&event.display_name, 60)
                        )),
                        Err(err) => result
                            .skipped
                            .push(format!("webconn resolve failed: {}", err)),
                    }
                }
            }
            _ => {}
        }
    }
    result
}

/// RFC3339 passes as-is; a date-only start ("YYYY-MM-DD", all-day events) is
/// anchored at 09:00 local time — recorded honestly via due_kind Synced and
/// the popup/panel showing the kind.
fn normalize_event_start(start: &str, skipped: &mut Vec<String>) -> Option<String> {
    if start.contains('T') && chrono::DateTime::parse_from_rfc3339(start).is_ok() {
        return Some(start.to_string());
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d") {
        if let Some(anchored) = date.and_hms_opt(9, 0, 0) {
            match chrono::Local.from_local_datetime(&anchored) {
                chrono::LocalResult::Single(at) => {
                    return Some(at.with_timezone(&chrono::Utc).to_rfc3339())
                }
                _ => {
                    skipped.push(format!("ambiguous local time for event date {}", start));
                    return None;
                }
            }
        }
    }
    skipped.push(format!("calendar event start not parseable: {}", start));
    None
}

// ---------------------------------------------------------------------------
// Sweep bookkeeping
// ---------------------------------------------------------------------------

/// Counts pushed with the `assistant-items-changed` event (light payload —
/// the UI pulls the decrypted list on its own terms).
#[derive(Debug, Clone, Serialize, Default)]
pub struct TaskCounts {
    pub open: usize,
    pub snoozed: usize,
    pub total_active: usize,
    pub next_due: Option<String>,
    /// (2026-10-15, I3) Items ADDED by the sweep that emitted this payload —
    /// id + title, for the chat lane's inline "Noted: … · Undo" chip. Empty
    /// on panel-action emits; bounded by the sweep's derivation cap.
    #[serde(default)]
    pub added: Vec<AddedItem>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct AddedItem {
    pub id: String,
    pub title: String,
}

pub fn count_tasks(vault_root: &std::path::Path, vault: &Vault) -> TaskCounts {
    let tasks = list_assistant_tasks(vault_root, vault);
    let open = tasks
        .iter()
        .filter(|task| task.state == TaskState::Task)
        .count();
    let snoozed = tasks
        .iter()
        .filter(|task| task.state == TaskState::Snoozed)
        .count();
    let next_due = tasks
        .iter()
        .filter(|task| task.state == TaskState::Task)
        .filter_map(|task| task.due.clone())
        .filter(|due| chrono::DateTime::parse_from_rfc3339(due).is_ok())
        .min();
    TaskCounts {
        open,
        snoozed,
        total_active: open + snoozed,
        next_due,
        added: Vec::new(),
    }
}

/// One honest, bounded line describing what the sweep did (≤300 chars —
/// the caller clips; the panel/popup show it verbatim).
fn build_sweep_note(
    model_note: &Option<String>,
    connector_note: &Option<String>,
    skipped: &[String],
    added: usize,
    updated: usize,
) -> String {
    let mut parts = Vec::new();
    if added > 0 {
        parts.push(format!("{} new item(s)", added));
    }
    if updated > 0 {
        parts.push(format!("{} event update(s)", updated));
    }
    if let Some(note) = model_note {
        parts.push(format!("AI: {}", note));
    }
    if let Some(note) = connector_note {
        parts.push(format!("connector: {}", note));
    }
    if !skipped.is_empty() {
        parts.push(format!(
            "{} skip(s) — first: {}",
            skipped.len(),
            skipped.first().cloned().unwrap_or_default()
        ));
    }
    if parts.is_empty() {
        "nothing new".to_string()
    } else {
        parts.join(" · ")
    }
}

// ---------------------------------------------------------------------------
// Commands (Stage 2) — the panel, popup, and Settings call these. All vault
// access is synchronous under the shared mutex (no awaits inside any guard),
// the read/write pattern matches main.rs vault commands, and every state or
// item change emits the events the UI listens for.
// ---------------------------------------------------------------------------

/// What `assistant_list_items` returns: decrypted rows + honest counts.
#[derive(Debug, Clone, Serialize)]
pub struct AssistantItems {
    pub tasks: Vec<AssistantTask>,
    pub counts: TaskCounts,
}

const VAULT_LOCKED_MSG: &str =
    "assistant paused — the vault is locked, records are unreadable until unlock";

/// One synchronous vault critical section for a command: locks, re-checks the
/// master key (a locked vault is an honest error, not a fallback), and hands
/// `&mut Vault` + the live root to `op`. Sync commands only — no awaits in
/// scope, so the guard never crosses one.
pub(crate) fn with_task_vault<T>(
    vault_arc: &Arc<std::sync::Mutex<Option<Vault>>>,
    op: impl FnOnce(&mut Vault, &std::path::Path) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = match vault_arc.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(vault) = guard.as_mut().filter(|vault| vault.master_key().is_some()) else {
        return Err(VAULT_LOCKED_MSG.to_string());
    };
    let vault_root = vault.vault_root().to_path_buf();
    (op)(vault, &vault_root)
}

fn build_items(vault_root: &std::path::Path, vault: &Vault) -> AssistantItems {
    AssistantItems {
        counts: count_tasks(vault_root, vault),
        tasks: list_assistant_tasks(vault_root, vault),
    }
}

fn read_item(vault: &Vault, item_id: &str) -> Result<AssistantTask, String> {
    let (record, plaintext) = vault
        .read_record(item_id)
        .map_err(|e| format!("item not found: {}", e))?;
    let task = serde_json::from_slice::<AssistantTask>(&plaintext)
        .map_err(|e| format!("item record unreadable: {}", e))?;
    if record.tombstone
        || record.record_type != RecordType::Task
        || record.record_id != item_id
        || task.id != item_id
        || task.kind != ASSISTANT_TASK_KIND
    {
        return Err("record is not an assistant item".to_string());
    }
    Ok(task)
}

/// Load one task, apply `edit`, persist it (same record id = update).
fn edit_item(
    vault_arc: &Arc<std::sync::Mutex<Option<Vault>>>,
    item_id: &str,
    edit: impl FnOnce(&mut AssistantTask),
) -> Result<AssistantItems, String> {
    with_task_vault(vault_arc, |vault, root| {
        let mut task = read_item(vault, item_id)?;
        if matches!(task.state, TaskState::Done | TaskState::Cancelled) {
            // Stale popup actions must not revive a terminal task.
            return Ok(build_items(root, vault));
        }
        edit(&mut task);
        save_assistant_task(vault, &mut task)?;
        Ok(build_items(root, vault))
    })
}

/// The status-card content, read on demand (no sweep side effects).
pub fn status_now(app: &tauri::AppHandle) -> AssistantStatus {
    let state = app.state::<AssistantState>();
    let model_status_now = model_lane_status(app.state::<ModelManagerState>().inner());
    let chat_runs_active = app
        .state::<crate::harness_bridge::HarnessRunRegistry>()
        .active_count();
    let (mirror_email, mirror_calendar, mirror_web, mirror_suppressed, quiet) = {
        let mem = match state.inner.lock() {
            Ok(m) => m,
            Err(poisoned) => poisoned.into_inner(),
        };
        (
            mem.connected_email,
            mem.connected_calendar,
            mem.connected_web,
            mem.suppressed_alerts,
            quiet_hours_active(&mem.prefs),
        )
    };
    let guard = match state.vault.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(vault) = guard.as_ref().filter(|vault| vault.master_key().is_some()) else {
        return AssistantStatus {
            vault_unlocked: false,
            paused: true,
            model_status: model_status_now,
            chat_runs_active,
            ..Default::default()
        };
    };
    let vault_root = vault.vault_root().to_path_buf();
    let runtime = get_assistant_runtime(&vault_root, vault);
    AssistantStatus {
        review_hour: runtime.prefs.review_hour.clone(),
        enabled: runtime.enabled,
        paused: runtime.paused,
        vault_unlocked: true,
        model_status: model_status_now,
        chat_runs_active,
        quiet_hours_active: quiet,
        connected_email: mirror_email,
        connected_calendar: mirror_calendar,
        connected_web: mirror_web,
        suppressed_alerts: mirror_suppressed,
        last_sweep: runtime.last_sweep.clone(),
        last_note: runtime.last_note.clone(),
        sweeps: runtime.sweeps,
        notes: Vec::new(),
    }
}

#[tauri::command]
pub async fn assistant_status(app: tauri::AppHandle) -> AssistantStatus {
    // The status read touches the vault mutex inside status_now, so it
    // runs on a blocking worker: no vault-mutex acquisition on the UI
    // thread (wedge cure 2026-11-13).
    tauri::async_runtime::spawn_blocking(move || status_now(&app))
        .await
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// whatsapp.recent — model-facing read of the watcher's recent inbound mail.
// 2026-11-04 owner round: the briefing taught "WhatsApp = browser lane" only;
// the watcher ALREADY reads inbound messages, so the model needed a native
// window into what it saw. Read-only, vault-local, redacted; no send path
// exists anywhere on desktop (owner read-only discipline, brief whatsapp.rs).
// ---------------------------------------------------------------------------

/// Manifest facts for whatsapp.recent, handle-free (tests assert the text).
fn whatsapp_recent_description() -> String {
    "Read the RECENT inbound WhatsApp messages the local read-only watcher has delivered (newest first, redacted, from the encrypted vault's runtime log; the last sweep's stamp is included). Honest scope: inbound messages observed since the watcher was linked are covered — reading FULL chat history or SENDING is not native; those are browser-lane work on WhatsApp Web. Tells you plainly when the vault is locked / WhatsApp is not linked yet.".to_owned()
}

fn whatsapp_recent_manifest() -> ToolManifest {
    ToolManifest {
        id: "whatsapp.recent".to_owned(),
        version: "1.0.0".to_owned(),
        description: whatsapp_recent_description(),
        input_schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#
            .to_owned(),
        output_schema: r#"{"type":"string"}"#.to_owned(),
        required_capabilities: CapabilitySet::from_slice(&[Capability::Network]),
        supported_levels: vec![ExecutionLevel::L1, ExecutionLevel::L2, ExecutionLevel::L3],
        determinism: Determinism::Idempotent,
        side_effect: SideEffect::Read,
        confirmation: ConfirmationMode::Never,
        concurrency_safe: false,
        default_timeout: Duration::from_secs(90),
        max_output_bytes: 64 * 1024,
        verification: "wa-recent-runtime-read-v1".to_owned(),
        compensation: "none".to_owned(),
    }
}

/// Execution, handle-free (tests assert every branch's honest text).
fn execute_whatsapp_recent(
    vault_arc: &Arc<std::sync::Mutex<Option<Vault>>>,
) -> Result<String, String> {
    let mut guard = vault_arc
        .lock()
        .map_err(|e| format!("Vault mutex poisoned: {e}"))?;
    let Some(vault) = guard.as_mut().filter(|vault| vault.master_key().is_some()) else {
        return Ok(
            "vault locked; WhatsApp reads are paused until the vault is unlocked".to_owned(),
        );
    };
    let vault_root = vault.vault_root().to_path_buf();
    let runtime = get_assistant_runtime(&vault_root, vault);
    if runtime.wa_session_b64.is_none() {
        return Ok(
            "UNLINKED: no WhatsApp watcher is linked — link it once in the Assistant panel (scan the QR yourself; never share credentials). Until then the browser lane on WhatsApp Web is the only WhatsApp reading path (new inbound messages will NOT be noticed in the background)."
                .to_owned(),
        );
    }
    let as_of = runtime
        .last_sweep
        .clone()
        .unwrap_or_else(|| "never".to_owned());
    if runtime.wa_recent_lines.is_empty() {
        return Ok(format!(
            "CONNECTED (watcher linked; last sweep {as_of}) but NO recent inbound WhatsApp messages are recorded yet — either no one messaged since the watcher started or the watcher is offline (Assistant panel shows its live status). Full chats remain browser-lane work on WhatsApp Web."
        ));
    }
    let mut out = format!(
        "WhatsApp watcher snapshot as of the last sweep ({}), newest last, recent inbound ONLY (inbound messages observed since the watcher was linked; full chat history and sending are browser-lane work on WhatsApp Web):\n",
        as_of
    );
    for line in &runtime.wa_recent_lines {
        out.push_str(&format!("\n- {line}"));
    }
    Ok(out)
}

pub(crate) struct WhatsappRecentTool {
    manifest: ToolManifest,
    vault: Arc<std::sync::Mutex<Option<Vault>>>,
}

impl WhatsappRecentTool {
    pub(crate) fn new(vault: Arc<std::sync::Mutex<Option<Vault>>>) -> Self {
        Self {
            manifest: whatsapp_recent_manifest(),
            vault,
        }
    }
}

impl Tool for WhatsappRecentTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &ToolArguments) -> HarnessResult<()> {
        if arguments.keys().any(|key| ![""].contains(&key.as_str())) {
            return Err(Failure::invalid(
                self.manifest.id.as_str(),
                "tool call contains an unsupported argument",
            ));
        }
        Ok(())
    }

    fn execute(
        &self,
        _arguments: &ToolArguments,
        context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        context.cancel.check("whatsapp.recent")?;
        let text = execute_whatsapp_recent(&self.vault);
        // Lock / UNLINKED / honest-empty states are guidance, not failures —
        // the same honest-state discipline as the provider/webconn family.
        let text = match text {
            Ok(text) => text,
            Err(message) if message.contains("vault locked") => message,
            Err(message) => {
                let message = clip(&redact_key_shapes(&message), 400);
                return Err(Failure::new(
                    ErrorCode::ToolFailed,
                    FailureClass::Execution,
                    self.manifest.id.as_str(),
                    message,
                ));
            }
        };
        let text = clip(&text, 64 * 1024);
        Ok(ToolOutput {
            value: Value::String(text.clone()),
            model_content: text,
            presentation: std::collections::BTreeMap::from([(
                "kind".to_owned(),
                "whatsapp".to_owned(),
            )]),
        })
    }
}

/// Registered on every tool-enabled lane next to mail./calendar./webconn.
/// (2026-11-04): Network capability keeps exposure the same as the mail
/// family; the personal lane's tool allowlist deliberately does NOT include
/// whatsapp.recent (read-only or not, it is not on the reviewed personal set).
pub(crate) fn whatsapp_read_tools(
    vault: Arc<std::sync::Mutex<Option<Vault>>>,
) -> Vec<Arc<dyn Tool>> {
    vec![Arc::new(WhatsappRecentTool::new(vault)) as Arc<dyn Tool>]
}

/// LAST-RESORT native Windows toast (2026-11-04): called by the frontend ONLY
/// when its floating popup could not be created (a JS-created window never
/// started its WebView2 — defect #40 class). TITLE-CLASS content only, the
/// same discipline the backend's own notification fallback enforces; a
/// failure here is silent (nothing more can be done from a lost-popup path).
#[tauri::command]
pub fn assistant_toast(app: tauri::AppHandle, title: String, body: String) -> Result<(), String> {
    if title.is_empty() || title.len() > 200 || body.len() > 400 {
        return Err("assistant_toast requires a 1-200-byte title and a ≤400-byte body".into());
    }
    use tauri_plugin_notification::NotificationExt;
    let _ = app
        .notification()
        .builder()
        .title(clip(&redact_key_shapes(&title), 96))
        .body(clip(&redact_key_shapes(&body), 240))
        .show();
    Ok(())
}

#[tauri::command]
pub async fn assistant_list_items(app: tauri::AppHandle) -> Result<AssistantItems, String> {
    // The boot-burst panel call ran this scan/decrypt on the MAIN thread and
    // wedged the pump behind the shared vault mutex (wedge snapshots
    // 2026-11-13, boots 1/3: NtWaitForAlertByThreadId ← Mutex::lock_contended
    // ← assistant_list_items). The blocking worker keeps the pump free.
    let vault_arc = app.state::<AssistantState>().vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_task_vault(&vault_arc, |vault, root| Ok(build_items(root, vault)))
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))?
}

#[tauri::command]
pub async fn assistant_set_enabled(
    app: tauri::AppHandle,
    enabled: bool,
) -> Result<AssistantStatus, String> {
    // Panel lane must not take the shared vault mutex on the UI thread
    // (wedge snapshots 2026-11-13). The blocking worker mirrors
    // assistant_list_items.
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let stop_epoch = app.state::<AssistantState>().stop_epoch.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_task_vault(&vault_arc, |vault, root| {
            let mut runtime = load_dedup_assistant_runtime(root, vault);
            runtime.enabled = enabled;
            save_assistant_runtime(vault, &mut runtime)?;
            if !enabled {
                stop_epoch.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    if enabled {
        app.state::<AssistantState>().wake();
    }
    emit_status(&app, &status_now(&app));
    Ok(status_now(&app))
}

#[tauri::command]
pub async fn assistant_set_paused(
    app: tauri::AppHandle,
    paused: bool,
) -> Result<AssistantStatus, String> {
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let stop_epoch = app.state::<AssistantState>().stop_epoch.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_task_vault(&vault_arc, |vault, root| {
            let mut runtime = load_dedup_assistant_runtime(root, vault);
            runtime.paused = paused;
            save_assistant_runtime(vault, &mut runtime)?;
            if paused {
                stop_epoch.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    if !paused {
        app.state::<AssistantState>().wake();
    }
    emit_status(&app, &status_now(&app));
    Ok(status_now(&app))
}

#[tauri::command]
pub async fn assistant_item_complete(
    app: tauri::AppHandle,
    item_id: String,
) -> Result<AssistantItems, String> {
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let items = tauri::async_runtime::spawn_blocking(move || {
        edit_item(&vault_arc, &item_id, |task| {
            // Done is terminal: derivation never revives a done/cancelled title
            // or its evidence source (brief §5).
            let was_pending = task.state != TaskState::Done;
            task.state = TaskState::Done;
            task.snooze_until = None;
            task.updated_at = now_iso();
            // §7 traceability: the completion carries WHO did it. This command is
            // the ONLY live writer of Done in the app — a later Done flip without
            // this user receipt would be a provable anomaly, not a mystery.
            if was_pending {
                task.evidence.push(Evidence {
                    source: "user".to_string(),
                    source_id: None,
                    snippet: "marked Done from the Assistant UI".to_string(),
                    at: task.updated_at.clone(),
                });
            }
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    emit(&app, "assistant-items-changed", items.counts.clone());
    Ok(items)
}

#[tauri::command]
pub async fn assistant_item_snooze(
    app: tauri::AppHandle,
    item_id: String,
    minutes: u64,
) -> Result<AssistantItems, String> {
    if minutes == 0 || minutes > 14 * 24 * 60 {
        return Err("snooze must be between 1 minute and 14 days".to_string());
    }
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let items = tauri::async_runtime::spawn_blocking(move || {
        edit_item(&vault_arc, &item_id, |task| {
            task.state = TaskState::Snoozed;
            task.snooze_until =
                Some((chrono::Utc::now() + chrono::Duration::minutes(minutes as i64)).to_rfc3339());
            task.updated_at = now_iso();
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    // state.wake() unnecessary: the 90s reminder tick re-arms the snooze.
    emit(&app, "assistant-items-changed", items.counts.clone());
    Ok(items)
}

#[tauri::command]
pub async fn assistant_item_reject(
    app: tauri::AppHandle,
    item_id: String,
) -> Result<AssistantItems, String> {
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let items = tauri::async_runtime::spawn_blocking(move || {
        with_task_vault(&vault_arc, |vault, root| {
            let task = read_item(vault, &item_id)?;
            if matches!(task.state, TaskState::Done | TaskState::Cancelled) {
                return Ok(build_items(root, vault));
            }
            tombstone_assistant_task(vault, &item_id)?;
            Ok::<AssistantItems, String>(build_items(root, vault))
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    emit(&app, "assistant-items-changed", items.counts.clone());
    Ok(items)
}

#[tauri::command]
pub async fn assistant_add_item(
    app: tauri::AppHandle,
    title: String,
    detail: Option<String>,
    why: Option<String>,
    category: String,
    due: Option<String>,
) -> Result<AssistantItems, String> {
    // Validation is lock-free and stays on the caller side before the
    // blocking worker takes the vault.
    if title.trim().is_empty() {
        return Err("give the item a title".to_string());
    }
    let due_clean = due.map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
    if let Some(d) = &due_clean {
        chrono::DateTime::parse_from_rfc3339(d)
            .map_err(|e| format!("due is not an RFC3339 timestamp: {}", e))?;
    }
    // Everything the user typed is THEIR evidence (brief §6): the quote is
    // the user's own request, the source is the panel itself.
    let candidate = Candidate {
        title: clip(title.trim(), 160),
        detail: detail
            .map(|d| clip(d.trim(), 300))
            .filter(|d| !d.is_empty()),
        why: why.map(|w| clip(w.trim(), 300)).filter(|w| !w.is_empty()),
        category: normalize_category(Some(category.trim())),
        due: due_clean.clone(),
        due_kind: due_clean.as_ref().map(|_| DueKind::LocalReminder),
        person: None,
        quote: "added by you from the Assistant panel".to_string(),
        origin: "user".to_string(),
        source_session: String::new(),
        source_record_id: String::new(),
        src_kind: String::new(),
    };
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let items = tauri::async_runtime::spawn_blocking(move || {
        with_task_vault(&vault_arc, |vault, root| {
            let mut task = task_from_candidate(&candidate, now_iso());
            save_assistant_task(vault, &mut task)?;
            Ok(build_items(root, vault))
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    emit(&app, "assistant-items-changed", items.counts.clone());
    Ok(items)
}

#[tauri::command]
pub async fn assistant_get_review_card(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let card: Option<crate::daily_review::ReviewCard> =
        tauri::async_runtime::spawn_blocking(move || {
            with_task_vault(&vault_arc, |vault, root| {
                Ok(load_dedup_assistant_runtime(root, vault).last_review)
            })
        })
        .await
        .map_err(|e| format!("Assistant panel worker failed: {}", e))?
        .unwrap_or(None);
    Ok(serde_json::json!({ "card": card }))
}

// Keep the once-per-day claim, owner preferences, content and write in one
// vault transaction. Never treat a disabled connector as an empty inbox.
fn local_review(
    vault_arc: &Arc<std::sync::Mutex<Option<Vault>>>,
    force: bool,
    current: impl Fn() -> bool,
) -> Option<crate::daily_review::ReviewCard> {
    use crate::daily_review::{compose_review, review_due, ReviewItem, REVIEW_CURSOR_KEY};
    with_task_vault(vault_arc, |vault, root| {
        if !current() {
            return Ok(None);
        }
        let mut runtime = load_dedup_assistant_runtime(root, vault);
        let date = if force {
            chrono::Local::now().format("%Y-%m-%d").to_string()
        } else {
            if !runtime.enabled || runtime.paused {
                return Ok(None);
            }
            let last = runtime.cursors.get(REVIEW_CURSOR_KEY).map(String::as_str);
            let Some(date) = review_due(&runtime.prefs, last) else {
                return Ok(None);
            };
            date
        };
        let ledger = crate::outcome_ledger::active_entries(vault);
        let mut card = compose_review(&ConnectorData::default(), &ledger, &[]);
        card.items.retain(|item| item.section == "parked");
        card.deferred = vec!["Local review only. No accounts checked.".into()];
        let mut open = list_assistant_tasks(root, vault);
        open.retain(|t| {
            t.origin == "user" && matches!(t.state, TaskState::Task | TaskState::Snoozed)
        });
        open.sort_by_key(|task| {
            task.snooze_until
                .as_ref()
                .or(task.due.as_ref())
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map_or(i64::MAX, |at| at.timestamp())
        });
        for task in open.iter().take(8) {
            let evidence = if let Some(until) = &task.snooze_until {
                format!("Snoozed until {until}")
            } else if let Some(due) = &task.due {
                format!("Due {due}")
            } else {
                "No due date".into()
            };
            card.items.push(ReviewItem {
                section: "reminder".into(),
                title: clip(&redact_key_shapes(&task.title), 160),
                evidence,
            });
        }
        if open.len() > 8 {
            card.deferred
                .push(format!("Showing 8 of {} open manual items.", open.len()));
        }
        card.review_date = date.clone();
        runtime.cursors.insert(REVIEW_CURSOR_KEY.into(), date);
        runtime.last_review = Some(card.clone());
        if !current() {
            return Ok(None);
        }
        save_assistant_runtime(vault, &mut runtime)?;
        Ok(Some(card))
    })
    .ok()
    .flatten()
}

/// P1 Daily Review — the panel's "compose now" (same prepare-only compose
/// as the scheduled pass; records the date either way). Never loads the
/// model; the vault work runs on a blocking worker (invariant 2026-11-13).
#[tauri::command]
pub async fn assistant_run_review_now(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<AssistantState>().vault.clone();
    let assistant = app.state::<AssistantState>();
    let desktop = app.state::<crate::DesktopVaultState>();
    let epoch = SweepEpoch::capture(&assistant.stop_epoch, &desktop.lock_epoch);
    let expected = epoch.captured;
    let host = app.clone();
    let card = {
        // No connector read, including on an explicit manual refresh.
        let connector = crate::assistant::ConnectorData::default();
        tauri::async_runtime::spawn_blocking(move || {
            let assistant = host.state::<AssistantState>();
            let vault = host.state::<crate::DesktopVaultState>();
            let valid = || {
                expected == SweepEpoch::capture(&assistant.stop_epoch, &vault.lock_epoch).captured
            };
            if crate::beta_scope::LAB {
                crate::daily_review::compose_and_persist(&vault_arc, &connector, true, valid)
            } else {
                local_review(&vault_arc, true, valid)
            }
        })
        .await
        .map_err(|e| format!("Assistant panel worker failed: {}", e))?
    };
    if !epoch.current() {
        return Err("The session changed. Open the review again.".into());
    }
    match card {
        Some(card) => {
            emit(&app, "assistant-review-card", &card);
            emit_status(&app, &status_now(&app));
            Ok(serde_json::json!({ "card": card }))
        }
        None => Ok(serde_json::json!({ "card": null })),
    }
}

/// P1 Daily Review — set the owner's review hour ("HH:MM"; empty/null
/// disables the scheduled pass). Validated like every other HH:MM pref.
#[tauri::command]
pub async fn assistant_set_review_hour(
    app: tauri::AppHandle,
    review_hour: Option<String>,
) -> Result<AssistantStatus, String> {
    let clean = review_hour
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty());
    if let Some(v) = &clean {
        if !valid_review_time(v) {
            return Err("Enter a local time in HH:MM format (00:00–23:59).".into());
        }
    }
    let vault_arc = app.state::<AssistantState>().vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_task_vault(&vault_arc, |vault, root| {
            let mut runtime = load_dedup_assistant_runtime(root, vault);
            runtime.prefs.review_hour = clean;
            save_assistant_runtime(vault, &mut runtime)
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    emit_status(&app, &status_now(&app));
    Ok(status_now(&app))
}

/// Popup preference (brief §3 disable option): persisted in the vault
/// runtime so a disabled popup survives restarts and routes alerts to the
/// native notification instead. The frontend keeps its own copy of the
/// position/always-on-top chrome in localStorage; THIS field decides the
/// alert channel on the backend side.
#[tauri::command]
pub async fn assistant_set_popup_enabled(
    app: tauri::AppHandle,
    enabled: bool,
) -> Result<AssistantStatus, String> {
    let in_memory = app.state::<AssistantState>();
    {
        let mut mem = match in_memory.inner.lock() {
            Ok(m) => m,
            Err(poisoned) => poisoned.into_inner(),
        };
        mem.prefs.popup_enabled = enabled;
    }
    let vault_arc = in_memory.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        with_task_vault(&vault_arc, |vault, root| {
            let mut runtime = load_dedup_assistant_runtime(root, vault);
            runtime.prefs.popup_enabled = enabled;
            save_assistant_runtime(vault, &mut runtime)
        })
    })
    .await
    .map_err(|e| format!("Assistant panel worker failed: {}", e))??;
    emit_status(&app, &status_now(&app));
    Ok(status_now(&app))
}

/// Manual refresh from the panel: force a connector-carrying sweep now
/// (cadence override), then wake the worker. The sweep is still gated the
/// same way — vault unlocked, model not busy, chat always wins.
#[tauri::command]
pub async fn assistant_derive_now(app: tauri::AppHandle) -> AssistantStatus {
    let state = app.state::<AssistantState>();
    {
        let mut mem = match state.inner.lock() {
            Ok(m) => m,
            Err(poisoned) => poisoned.into_inner(),
        };
        mem.force_connector = true;
    }
    state.wake();
    // The final status read touches the vault mutex inside status_now —
    // run it on a blocking worker (wedge cure 2026-11-13).
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || status_now(&app2))
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault(dir_path: &std::path::Path) -> (Vault, std::path::PathBuf) {
        let vault_root = dir_path.join("UNOONE");
        Vault::create(&vault_root, b"synthetic-assistant-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-assistant-pw").unwrap();
        (vault, vault_root)
    }

    fn turn(user: &str, assistant: &str) -> ChatTurn {
        ChatTurn::new("session-1", user, assistant)
    }

    fn task_template() -> AssistantTask {
        AssistantTask {
            kind: ASSISTANT_TASK_KIND.to_string(),
            schema: ASSISTANT_TASK_SCHEMA,
            id: String::new(),
            state: TaskState::Task,
            category: CAT_IMPORTANT.to_string(),
            title: "Call the dentist".to_string(),
            detail: None,
            why: None,
            requested_by: "user".to_string(),
            origin: "user".to_string(),
            due: None,
            due_kind: None,
            snooze_until: None,
            person: None,
            evidence: vec![],
            alerted_at: None,
            created_at: now_iso(),
            updated_at: now_iso(),
        }
    }

    fn candidate_template() -> Candidate {
        Candidate {
            title: "Call the dentist".to_string(),
            detail: None,
            why: None,
            category: CAT_CALL.to_string(),
            due: None,
            due_kind: None,
            person: None,
            quote: "i'll call the dentist".to_string(),
            origin: "model".to_string(),
            source_record_id: "r1".to_string(),
            src_kind: String::new(),
            source_session: String::new(),
        }
    }

    #[test]
    fn offline_review_is_manual_only_bounded_and_obeys_session_and_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let mut runtime = load_dedup_assistant_runtime(&root, &mut vault);
        runtime.prefs.review_hour = Some("00:00".into());
        runtime.prefs.quiet_from = None;
        runtime.prefs.quiet_until = None;
        save_assistant_runtime(&mut vault, &mut runtime).unwrap();
        for n in 0..11 {
            let mut task = task_template();
            task.title = format!("Manual {n}");
            if n == 0 {
                task.origin = "model".into();
            }
            if n == 1 {
                task.state = TaskState::Done;
            }
            save_assistant_task(&mut vault, &mut task).unwrap();
        }
        let shared = Arc::new(std::sync::Mutex::new(Some(vault)));
        assert!(local_review(&shared, true, || false).is_none());
        let card = local_review(&shared, false, || true).unwrap();
        assert_eq!(
            card.items
                .iter()
                .filter(|i| i.section == "reminder")
                .count(),
            8
        );
        assert!(card
            .items
            .iter()
            .all(|i| matches!(i.section.as_str(), "reminder" | "parked")
                && i.title != "Manual 0"
                && i.title != "Manual 1"));
        assert!(card.deferred.iter().any(|s| s.contains("8 of 9")));
        assert!(local_review(&shared, false, || true).is_none());
        assert!(local_review(&shared, true, || true).is_some());
    }

    #[test]
    fn task_record_roundtrip_persists_state_changes() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let mut task = task_template();
        task.due = Some("2026-10-15T10:00:00Z".to_string());
        task.due_kind = Some(DueKind::LocalReminder);
        task.evidence = vec![Evidence {
            source: "user".to_string(),
            source_id: None,
            snippet: "remind me to call the dentist".to_string(),
            at: now_iso(),
        }];
        save_assistant_task(&mut vault, &mut task).unwrap();
        assert!(!task.id.is_empty());

        let items = list_assistant_tasks(&root, &vault);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, task.id);
        assert_eq!(items[0].title, "Call the dentist");

        // Complete → Done persists (same-UUID rewrite).
        let mut done = items[0].clone();
        done.state = TaskState::Done;
        save_assistant_task(&mut vault, &mut done).unwrap();
        let items = list_assistant_tasks(&root, &vault);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].state, TaskState::Done);
    }

    #[test]
    fn reject_tombstones_and_cannot_revive() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let mut task = task_template();
        task.title = "Follow up with Sam".to_string();
        save_assistant_task(&mut vault, &mut task).unwrap();
        tombstone_assistant_task(&mut vault, &task.id).unwrap();
        assert!(list_assistant_tasks(&root, &vault).is_empty());
    }

    #[test]
    fn never_revive_blocks_done_and_cancelled_matches() {
        let mut done = task_template();
        done.id = "t1".to_string();
        done.state = TaskState::Done;
        done.title = "Call  the dentist".to_string();
        let candidate = candidate_template();
        let cancelled = {
            let mut t = done.clone();
            t.state = TaskState::Cancelled;
            t.title = "Book a cab".to_string();
            t
        };
        let reason = skip_reason(&candidate, &[&done.clone(), &cancelled]);
        assert!(reason.is_some());
        assert!(reason.unwrap().contains("never revived"));

        // Same title on an ACTIVE task → plain dedup skip.
        let active = AssistantTask {
            state: TaskState::Task,
            ..done
        };
        let snoozed = AssistantTask {
            state: TaskState::Snoozed,
            ..active.clone()
        };
        assert!(skip_reason(&candidate, &[&snoozed])
            .unwrap()
            .contains("dedup"));
        let reason = skip_reason(&candidate, &[&active]);
        assert!(reason.is_some());
        assert!(reason.unwrap().contains("dedup"));
    }

    #[test]
    fn missing_quote_or_tag_is_skipped_anti_invention() {
        let candidate = candidate_template();
        assert!(skip_reason(&candidate, &[]).is_none());

        let mut no_quote = candidate.clone();
        no_quote.quote = "   ".to_string();
        assert!(skip_reason(&no_quote, &[]).is_some());
    }

    #[test]
    fn review_disabled_survives_serde_while_legacy_defaults_still_apply() {
        let prefs = AlertPrefs {
            review_hour: None,
            ..Default::default()
        };
        let mut saved = serde_json::to_value(prefs).unwrap();
        assert_eq!(
            serde_json::from_value::<AlertPrefs>(saved.clone())
                .unwrap()
                .review_hour,
            None
        );
        saved.as_object_mut().unwrap().remove("review_hour");
        assert_eq!(
            serde_json::from_value::<AlertPrefs>(saved)
                .unwrap()
                .review_hour,
            default_review_hour()
        );
    }

    #[test]
    fn calendar_rearms_only_for_new_future_instant_and_discards_stale_popup() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let mut runtime = AssistantRuntime::default();
        save_assistant_runtime(&mut vault, &mut runtime).unwrap();
        let mut event = CalEvent {
            id: "a".into(),
            summary: "Review".into(),
            start: "2099-01-01T10:00:00Z".into(),
        };
        let mut batch = sync_calendar_events(&mut vault, &[event.clone(), event.clone()]);
        assert_eq!(batch.added.len(), 1);
        let mut queued = batch.added.pop().unwrap();
        queued.alerted_at = Some(now_iso());
        save_assistant_task(&mut vault, &mut queued).unwrap();
        event.start = "2099-01-01T11:00:00+01:00".into();
        assert_eq!(
            sync_calendar_events(&mut vault, &[event.clone()]).updated,
            0
        );
        let state = AssistantState::new(arc_vault(vault));
        assert!(live_alert_prefs(&state, &runtime.record_id, Some(&queued)).is_some());
        with_task_vault(&state.vault, |vault, _| {
            event.start = "2099-01-02T10:00:00Z".into();
            assert_eq!(sync_calendar_events(vault, &[event]).updated, 1);
            let tasks = list_assistant_tasks(&root, vault);
            assert_eq!(tasks.len(), 1);
            assert!(tasks[0].alerted_at.is_none());
            Ok(())
        })
        .unwrap();
        assert!(live_alert_prefs(&state, &runtime.record_id, Some(&queued)).is_none());
    }

    #[test]
    fn snoozed_due_item_wakes_once() {
        let mut task = task_template();
        task.state = TaskState::Snoozed;
        task.alerted_at = None;
        task.due = Some((chrono::Utc::now() - chrono::Duration::minutes(10)).to_rfc3339());
        task.snooze_until = task.due.clone();
        let prefs = AlertPrefs::default();
        let (_, action) = compute_reminder_actions(std::slice::from_ref(&task), &prefs)
            .pop()
            .unwrap();
        apply_reminder_action(&mut task, action, &prefs);
        assert_eq!(task.state, TaskState::Task);
        assert!(compute_reminder_actions(&[task], &prefs).is_empty());
    }

    #[test]
    fn snooze_expiry_and_alert_window_logic() {
        let now = chrono::Utc::now();
        let base = task_template();
        let prefs = AlertPrefs::default();

        // Snoozed task with a past snooze_until wakes; future does not.
        let mut past = base.clone();
        past.id = "past".to_string();
        past.state = TaskState::Snoozed;
        past.snooze_until = Some((now - chrono::Duration::minutes(5)).to_rfc3339());
        let mut future = base.clone();
        future.id = "future".to_string();
        future.state = TaskState::Snoozed;
        future.snooze_until = Some((now + chrono::Duration::minutes(30)).to_rfc3339());
        let actions = compute_reminder_actions(&[past, future], &prefs);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0].1, ReminderAction::Wake));

        // Timed task inside the lead window alerts once (alerted_at None).
        let mut within = base.clone();
        within.id = "within".to_string();
        within.due = Some((now + chrono::Duration::minutes(30)).to_rfc3339());
        let actions = compute_reminder_actions(&[within], &prefs);
        assert_eq!(actions.len(), 1);
        assert!(matches!(actions[0].1, ReminderAction::Alert));

        // Already alerted → never again (no repeated alerts, §3).
        let mut warned = base.clone();
        warned.id = "warned".to_string();
        warned.due = Some((now + chrono::Duration::minutes(30)).to_rfc3339());
        warned.alerted_at = Some(now.to_rfc3339());
        assert!(compute_reminder_actions(&[warned], &prefs).is_empty());

        // Far-future due (outside lead) does not alert.
        let mut far = base.clone();
        far.id = "far".to_string();
        far.due = Some((now + chrono::Duration::days(30)).to_rfc3339());
        assert!(compute_reminder_actions(&[far], &prefs).is_empty());

        // Stale overdue (> 7 days) does not alert.
        let mut stale = base.clone();
        stale.id = "stale".to_string();
        stale.due = Some((now - chrono::Duration::days(10)).to_rfc3339());
        assert!(compute_reminder_actions(&[stale], &prefs).is_empty());
    }

    #[test]
    fn review_hours_reject_extra_components_and_preserve_legacy_hours() {
        assert!(valid_review_time("23:59") && valid_review_time("00:00"));
        for bad in ["24:00", "12:60", "7", "7:30", "07:30:00", "+7:30", "07:3 "] {
            assert!(!valid_review_time(bad));
        }
        assert_eq!(parse_hhmm("7"), Some((7, 0)));
        assert_eq!(parse_hhmm("07:30:00"), None);
        for minute in 0..1440 {
            let overnight = !(420..1320).contains(&minute);
            assert_eq!(in_quiet_window(minute, 1320, 420), overnight);
            assert_eq!(in_quiet_window(minute, 420, 1320), !overnight);
            assert!(!in_quiet_window(minute, 420, 420));
        }
    }

    #[test]
    fn quiet_hours_config_parses_and_unconfigured_cases_inactive() {
        let mut prefs = AlertPrefs::default();
        assert!(!quiet_hours_active(&prefs));
        prefs.quiet_from = Some("22:00".to_string());
        prefs.quiet_until = Some("07:00".to_string());
        // Window logic itself depends on local wall time; here we assert the
        // shape helpers and that a well-formed pair does not panic.
        let _ = quiet_hours_active(&prefs);
        assert_eq!(parse_hhmm("22:00"), Some((22, 0)));
        assert_eq!(parse_hhmm("07:00"), Some((7, 0)));
        assert_eq!(parse_hhmm("25:00"), None);
        assert_eq!(parse_hhmm("garbage"), None);
    }

    fn finish_test_sweep(
        state: &AssistantState,
        stale: AssistantRuntime,
        wa: Vec<WaMessage>,
    ) -> PhaseThreeExit {
        apply_phase_three(
            &SweepEpoch::capture(&state.stop_epoch, &AtomicU64::new(0)),
            state.vault.clone(),
            stale,
            vec![candidate_template()],
            vec![],
            ConnectorData {
                wa,
                ..Default::default()
            },
            true,
            "new".into(),
            "new".into(),
            None,
            None,
            vec![],
            "LOADED".into(),
            Default::default(),
            Default::default(),
        )
    }

    #[test]
    fn resumed_or_relocked_sweep_cannot_reuse_old_batch() {
        let stop = AtomicU64::new(0);
        let lock = AtomicU64::new(0);
        let old = SweepEpoch::capture(&stop, &lock);
        assert!(old.current());
        stop.fetch_add(1, Ordering::SeqCst);
        assert!(!old.current());
        let resumed = SweepEpoch::capture(&stop, &lock);
        assert!(resumed.current());
        lock.fetch_add(1, Ordering::SeqCst);
        assert!(!resumed.current());
        assert!(SweepEpoch::capture(&stop, &lock).current());
    }

    #[test]
    fn paused_or_disabled_during_inference_discards_entire_batch() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let stale = AssistantRuntime::default();
        let mut task = task_template();
        task.title = "Just added".into();
        task.due = Some(now_iso());
        save_assistant_task(&mut vault, &mut task).unwrap();
        let state = AssistantState::new(arc_vault(vault));
        for (enabled, paused) in [(true, true), (false, false)] {
            let mut disk = AssistantRuntime {
                enabled,
                paused,
                ..Default::default()
            };
            with_task_vault(&state.vault, |vault, _| {
                disk.record_id = get_assistant_runtime(&root, vault).record_id;
                save_assistant_runtime(vault, &mut disk)
            })
            .unwrap();
            let wa = WaMessage {
                id: "pending".into(),
                ts: now_iso(),
                ..Default::default()
            };
            assert!(matches!(
                finish_test_sweep(&state, stale.clone(), vec![wa]),
                PhaseThreeExit::Stopped
            ));
            assert!(live_alert_prefs(&state, &disk.record_id, None).is_none());
            with_task_vault(&state.vault, |vault, root| {
                let saved = get_assistant_runtime(root, vault);
                assert_eq!(saved.sweeps, 0);
                assert!(saved.cursors.is_empty());
                assert!(saved.wa_recent_lines.is_empty());
                let tasks = list_assistant_tasks(root, vault);
                assert_eq!(tasks.len(), 1);
                assert!(tasks[0].alerted_at.is_none());
                Ok(())
            })
            .unwrap();
        }
    }

    #[test]
    fn sweep_respects_link_unlink_and_new_reminder_lead_time() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, _) = test_vault(dir.path());
        let mut task = task_template();
        task.title = "New reminder".into();
        task.due = Some((chrono::Utc::now() + chrono::Duration::minutes(30)).to_rfc3339());
        save_assistant_task(&mut vault, &mut task).unwrap();
        let mut stale = AssistantRuntime::default();
        stale.prefs.alert_lead_minutes = 60;
        let mut disk = stale.clone();
        disk.prefs.alert_lead_minutes = 0;
        disk.wa_me = Some("owner".into());
        disk.wa_session_b64 = Some("dGVzdA==".into());
        save_assistant_runtime(&mut vault, &mut disk).unwrap();
        let state = AssistantState::new(arc_vault(vault));
        let PhaseThreeExit::Complete {
            runtime,
            alert_events,
            runtime_save_err,
            ..
        } = finish_test_sweep(&state, stale, vec![])
        else {
            panic!("link should survive")
        };
        assert!(runtime_save_err.is_none() && alert_events.is_empty());
        assert_eq!(runtime.wa_me, disk.wa_me);
        assert_eq!(runtime.wa_session_b64, disk.wa_session_b64);
        assert_eq!(
            live_alert_prefs(&state, &disk.record_id, None)
                .unwrap()
                .alert_lead_minutes,
            0
        );
        let mut unlinked = runtime.clone();
        unlinked.wa_me = None;
        unlinked.wa_session_b64 = None;
        with_task_vault(&state.vault, |vault, _| {
            save_assistant_runtime(vault, &mut unlinked)
        })
        .unwrap();
        assert!(matches!(
            finish_test_sweep(&state, runtime.clone(), vec![WaMessage::default()]),
            PhaseThreeExit::Stopped
        ));
        let PhaseThreeExit::Complete {
            runtime,
            runtime_save_err,
            ..
        } = finish_test_sweep(&state, runtime, vec![])
        else {
            panic!("unlink should survive")
        };
        assert!(runtime_save_err.is_none());
        assert!(runtime.wa_me.is_none() && runtime.wa_session_b64.is_none());
    }

    #[test]
    fn runtime_record_roundtrip_keeps_cursors_and_identity() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let mut runtime = get_assistant_runtime(&root, &vault);
        assert!(runtime.record_id.is_empty());
        runtime.enabled = true;
        runtime
            .cursors
            .insert("chat_turn".to_string(), "2026-10-15T10:00:00Z".to_string());
        runtime.retries.insert("model_derive".to_string(), 2);
        runtime.prefs.quiet_from = Some("22:00".to_string());
        save_assistant_runtime(&mut vault, &mut runtime).unwrap();
        assert!(!runtime.record_id.is_empty());

        // Reload from the same vault (restart semantics).
        let reloaded = get_assistant_runtime(&root, &vault);
        assert_eq!(reloaded.record_id, runtime.record_id);
        assert_eq!(
            reloaded.cursors.get("chat_turn").map(String::as_str),
            Some("2026-10-15T10:00:00Z")
        );
        assert_eq!(reloaded.retries.get("model_derive").copied(), Some(2));
        assert_eq!(reloaded.prefs.quiet_from.as_deref(), Some("22:00"));
        assert!(reloaded.enabled);

        // A second save rewrites the same record (no duplicate runtimes).
        let mut second = reloaded;
        second.last_note = Some("done".to_string());
        save_assistant_runtime(&mut vault, &mut second).unwrap();
        let again = get_assistant_runtime(&root, &vault);
        assert_eq!(again.record_id, runtime.record_id);
        assert_eq!(again.last_note.as_deref(), Some("done"));
    }

    #[test]
    fn runtime_pick_is_deterministic_and_dedup_collapses_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        // Plant record A: newest last_sweep, a non-default alert lead.
        let mut a = get_assistant_runtime(&root, &vault);
        a.last_sweep = Some("2026-10-15T10:00:00Z".to_string());
        a.prefs.alert_lead_minutes = 600;
        save_assistant_runtime(&mut vault, &mut a).unwrap();
        // Plant record B — a second live runtime record (the live-battery
        // flap shape). An empty record_id saves as a fresh second record.
        let mut b = AssistantRuntime::default();
        b.last_sweep = Some("2026-10-15T09:00:00Z".to_string());
        save_assistant_runtime(&mut vault, &mut b).unwrap();
        assert_ne!(a.record_id, b.record_id);

        // Repeated deterministic loads agree on the winner every time —
        // the flap fix (no first-wins tie-break).
        let first = get_assistant_runtime(&root, &vault);
        for _ in 0..5 {
            let again = get_assistant_runtime(&root, &vault);
            assert_eq!(again.record_id, first.record_id);
        }
        assert_eq!(first.record_id, a.record_id);
        assert_eq!(first.prefs.alert_lead_minutes, 600);

        // Dedup collapses the loser and reports it honestly.
        let deduped = load_dedup_assistant_runtime(&root, &mut vault);
        assert_eq!(deduped.record_id, a.record_id);
        assert!(deduped.last_note.as_deref().unwrap_or("").contains("dedup"));
        assert_eq!(first.prefs.alert_lead_minutes, 600);

        // Exactly one live runtime record remains, stable across loads.
        for _ in 0..3 {
            let after = get_assistant_runtime(&root, &vault);
            assert_eq!(after.record_id, a.record_id);
            assert_eq!(after.prefs.alert_lead_minutes, 600);
        }
        let live = documents::scan_record_metadata(&root)
            .into_iter()
            .filter(|e| !e.tombstone && e.record_type == RecordType::ContextSnapshot)
            .count();
        assert_eq!(live, 1);
    }

    #[test]
    fn keyphrase_extracts_clear_commitments_only() {
        let plain = turn("hello, how are you", "I am well, thanks!");
        assert!(deterministic_candidates(&plain).is_empty());

        let reminder = turn("remind me to check the oven", "done, noted");
        let cands = deterministic_candidates(&reminder);
        assert!(!cands.is_empty());
        assert_eq!(cands[0].category, CAT_IMPORTANT);
        assert_eq!(cands[0].origin, "keyphrase");
        assert!(cands[0].quote.contains("remind me to check the oven"));

        let call = turn("", "I'll call Maya about the invoice.");
        let cands = deterministic_candidates(&call);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].category, CAT_CALL);

        let follow = turn("", "Follow up with Priya on the contract.");
        let cands = deterministic_candidates(&follow);
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].category, CAT_REPLY);
    }

    #[test]
    fn exact_output_checks_are_not_saved_as_assistant_followups() {
        let checks = [
            turn("Reply with exactly: LIVE_CHECK_2026", "LIVE_CHECK_2026"),
            turn("Hi. Reply with exactly: TEST_OK", "TEST_OK"),
            turn("Please respond exactly: DONE", "DONE"),
            turn("Output exactly: READY", "READY"),
        ];
        for check in checks {
            assert!(is_exact_output_probe(&check));
            assert!(deterministic_candidates(&check).is_empty());
        }

        // An explicit reminder remains a real task even if its text asks for
        // an exact reply; the filter applies only to direct output probes.
        let reminder = turn(
            "Remind me to reply with exactly: READY tomorrow",
            "Understood.",
        );
        assert!(!is_exact_output_probe(&reminder));
        assert!(!deterministic_candidates(&reminder).is_empty());
    }

    #[test]
    fn model_lane_skips_output_probes_and_advances_the_scanned_window() {
        let probe = turn("Hi. Reply with exactly: LIVE_CHECK_2026", "LIVE_CHECK_2026");
        let probe_at = probe.timestamp.clone();
        let only_probe = vec![(probe, "probe-record".to_string())];
        let (eligible, max_seen, only_suppressed) = assistant_model_turn_window(&only_probe, "");
        assert!(eligible.is_empty());
        assert_eq!(max_seen, probe_at);
        assert!(only_suppressed);

        let probe = turn("Reply with exactly: TEST_OK", "TEST_OK");
        let reminder = turn("Remind me to check the oven", "Noted.");
        let reminder_at = reminder.timestamp.clone();
        let mixed = vec![
            (probe, "probe".to_string()),
            (reminder, "reminder".to_string()),
        ];
        let (eligible, max_seen, only_suppressed) = assistant_model_turn_window(&mixed, "");
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].1, "reminder");
        assert_eq!(max_seen, reminder_at);
        assert!(!only_suppressed);
    }

    #[test]
    fn derivation_prompt_tags_lines_and_stays_bounded_redacted() {
        let turns = vec![(
            turn("remind me to check the oven", "noted"),
            "turn-1".to_string(),
        )];
        let prompt = build_derivation_prompt(
            &turns,
            &[String::from("[email body]")],
            &[String::from(
                "WhatsApp · Sam — send the files before 9 tomorrow",
            )],
            &[],
        );
        assert!(prompt.contains("[T1]"));
        assert!(prompt.contains("[E1]"));
        assert!(prompt.contains("[W1]"));
        assert!(prompt.len() < 4900);

        // Long + key-shaped message text stays clipped and redacted (both lanes).
        let long_message = "x".repeat(5000) + " sk-abcdef1234abcdef1234abcdef1234ab";
        let turns = vec![(turn(&long_message, "ack"), "turn-2".to_string())];
        let mut connector = ConnectorData::default();
        connector.wa.push(WaMessage {
            id: "wa:x:1".to_string(),
            chat: "x@s.whatsapp.net".to_string(),
            name: String::new(),
            ts: "2026-10-15T10:00:00.000Z".to_string(),
            text: long_message.clone(),
        });
        let prompt = build_derivation_prompt(&turns, &[], &connector.wa_lines(), &[]);
        assert!(prompt.len() < 4900);
        assert!(!prompt.contains("sk-abcdef1234abcdef1234abcdef1234ab"));
        assert!(prompt.contains("[redacted]"));
        assert!(prompt.contains("[W1]"));
    }

    #[test]
    fn derivation_system_prompt_carries_the_date_anchor() {
        let now = chrono::Local::now();
        let prompt = derivation_system_prompt(now);
        // The bounded const is kept verbatim, then the anchor is appended.
        assert!(prompt.contains(DERIVATION_SYSTEM_PROMPT));
        assert!(prompt.contains("Today is"));
        assert!(prompt.contains(now.format("%Y-%m-%d").to_string().as_str()));
        assert!(prompt.contains("UTC"));
        // The relative-date rule is present, so small/non-thinking models
        // have an explicit instruction to anchor the year.
        assert!(prompt.contains("current year"));
        // The offset rule is present: the model must emit the person's
        // local offset, not Z (live defect: "9 in the morning" landed as
        // 09:00Z = 14:30 IST under the Z habit).
        assert!(prompt.contains("NEVER use 'Z'"));
        assert!(prompt.contains(now.format("%:z").to_string().as_str()));
    }

    #[test]
    fn model_candidate_naive_due_gets_local_offset_not_z() {
        let at = now_iso();
        // Naive (no offset) due: parseable for the sweep only after the
        // local offset is appended; the stored string carries the offset.
        let naive = candidate_template();
        let naive = Candidate {
            due: Some("2030-05-02T09:00:00".into()),
            ..naive
        };
        let task = task_from_candidate(&naive, at.clone());
        let stored = task.due.clone().expect("naive due becomes offset due");
        assert!(chrono::DateTime::parse_from_rfc3339(&stored).is_ok());
        assert!(stored.contains(':') && !stored.ends_with('Z'));
    }

    #[test]
    fn model_candidate_offset_due_is_kept_verbatim() {
        let at = now_iso();
        let offset = Candidate {
            origin: "model".into(),
            due: Some("2030-05-02T09:00:00+05:30".into()),
            ..candidate_template()
        };
        let task = task_from_candidate(&offset, at);
        assert_eq!(task.due.as_deref(), Some("2030-05-02T09:00:00+05:30"));
    }

    #[test]
    fn model_candidate_far_past_due_is_stripped_not_kept() {
        let mut cand = candidate_template();
        assert_eq!(cand.origin, "model");
        cand.due = Some("2023-10-27T09:00:00Z".to_string());
        cand.due_kind = Some(DueKind::LocalReminder);
        let task = task_from_candidate(&cand, now_iso());
        assert!(task.due.is_none());
        assert_eq!(task.due_kind, Some(DueKind::Proposed));

        // A fresh forward due passes through untouched.
        let mut fwd = cand.clone();
        fwd.due = Some((chrono::Utc::now() + chrono::Duration::hours(2)).to_rfc3339());
        let task = task_from_candidate(&fwd, now_iso());
        assert!(task.due.is_some());

        // A "yesterday" due inside the 1-day grace is kept (calendar events
        // that just crossed midnight must not be dropped).
        let mut grace = cand.clone();
        grace.due = Some((chrono::Utc::now() - chrono::Duration::hours(6)).to_rfc3339());
        let task = task_from_candidate(&grace, now_iso());
        assert!(task.due.is_some());

        // Keyphrase/manual candidates are never clamped (not model output).
        let mut manual = cand;
        manual.origin = "keyphrase".to_string();
        manual.due = Some("2023-10-27T09:00:00Z".to_string());
        let task = task_from_candidate(&manual, now_iso());
        assert!(task.due.is_some());
    }

    #[test]
    fn candidates_json_parses_wrapped_and_bare_arrays() {
        let fence = "```json\n{\"tasks\":[{\"title\":\"Call Sam\",\"category\":\"call\",\
                     \"source\":\"T1\",\"quote\":\"call Sam today\"}]}\n```";
        let parsed = parse_candidates_json(fence).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].category, CAT_CALL);
        assert_eq!(parsed[0].origin, "model");
        assert_eq!(parsed[0].source_record_id, "T1");

        let bare = "[{\"title\":\"Deadline moved\",\"category\":\"deadline\",\
                    \"source\":\"T2\",\"quote\":\"deadline for taxes is Friday\"}]";
        let parsed = parse_candidates_json(bare).unwrap();
        assert_eq!(parsed[0].category, CAT_DEADLINE);

        let junk = "I could not find anything noteworthy.";
        assert!(parse_candidates_json(junk).is_err());

        // No-source / no-quote items are dropped before upsert (§6).
        let untagged = "[{\"title\":\"Ghost item\",\"quote\":\"hello there\"}]";
        let parsed = parse_candidates_json(untagged).unwrap();
        assert!(parsed.is_empty());
    }

    #[test]
    fn with_task_vault_errors_honestly_when_locked() {
        let vault_arc: Arc<std::sync::Mutex<Option<Vault>>> = Arc::new(std::sync::Mutex::new(None));
        let err = with_task_vault(&vault_arc, |_, _| Ok(())).err().unwrap();
        assert!(err.contains("locked"), "{}", err);
    }

    #[test]
    fn edit_item_completes_and_derivation_never_revives_it() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _root) = test_vault(dir.path());
        let arc = Arc::new(std::sync::Mutex::new(Some(vault)));
        // Seed a task directly, then complete it through the command helper.
        let mut guard = arc.lock().unwrap();
        let vault = guard.as_mut().unwrap();
        let mut task = task_template();
        save_assistant_task(vault, &mut task).unwrap();
        drop(guard);
        let items = edit_item(&arc, &task.id, |t| {
            t.state = TaskState::Done;
            t.snooze_until = None;
        })
        .unwrap();
        assert_eq!(items.counts.open, 0);
        assert_eq!(items.tasks.len(), 1);
        assert_eq!(items.tasks[0].state, TaskState::Done);
        let stale = edit_item(&arc, &task.id, |t| t.state = TaskState::Snoozed).unwrap();
        assert_eq!(stale.tasks[0].state, TaskState::Done);
        // A later sweep candidate with the same title is never-revive-skipped.
        let done = &items.tasks[0];
        let reason = skip_reason(&candidate_template(), &[done]);
        assert!(reason.unwrap().contains("never revived"));
    }

    #[test]
    fn redaction_strips_key_shapes_but_keeps_sentences() {
        assert_eq!(
            redact_key_shapes("use this key sk-abcdef1234abcdef1234abcdef1234ab ok"),
            "use this key [redacted] ok"
        );
        assert_eq!(
            redact_key_shapes("call Sam about the invoices"),
            "call Sam about the invoices"
        );
        assert_eq!(
            redact_key_shapes("bearer Abcdef123456Abcdef123456Abcdef1234"),
            "bearer [redacted]"
        );
    }

    #[test]
    fn redaction_covers_otp_blobs_but_keeps_phones_dates_and_times() {
        // 2026-11-13 (P1 review card): an OTP-range digit run (6–9) is a key
        // shape even when the whole piece is short — a code never shows.
        assert_eq!(
            redact_key_shapes("here is your otp 424242 to log in"),
            "here is your otp [redacted] to log in"
        );
        assert_eq!(
            redact_key_shapes("code 42424242 expires today"),
            "code [redacted] expires today"
        );
        // A separator does not hide a long run of digits in a card-size blob.
        assert_eq!(
            redact_key_shapes("card 4242-4242-4242-4242 on file"),
            "card [redacted] on file"
        );
        assert_eq!(
            redact_key_shapes("account 424242424242 confirmed"),
            "account [redacted] confirmed"
        );
        // 10+ digit runs are phone numbers (2026-11-04 contract) and survive.
        assert_eq!(
            redact_key_shapes("call me back at +919876543210 about the rent"),
            "call me back at +919876543210 about the rent"
        );
        // Dates, times and small numbers never build a 6-digit run.
        assert_eq!(
            redact_key_shapes("standup at 09:00 on 2026-11-13, room 3"),
            "standup at 09:00 on 2026-11-13, room 3"
        );
    }

    #[test]
    fn task_counts_reflect_record_set() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let counts = count_tasks(&root, &vault);
        assert_eq!(counts.open, 0);
        assert_eq!(counts.total_active, 0);
        let mut task = task_template();
        task.category = CAT_DEADLINE.to_string();
        task.due = Some("2026-10-16T09:00:00Z".to_string());
        task.due_kind = Some(DueKind::LocalReminder);
        save_assistant_task(&mut vault, &mut task).unwrap();
        let counts = count_tasks(&root, &vault);
        assert_eq!(counts.open, 1);
        assert_eq!(counts.total_active, 1);
        assert_eq!(counts.next_due.as_deref(), Some("2026-10-16T09:00:00Z"));
    }

    /// Back-compat (2026-10-15): runtime records saved BEFORE the
    /// popup_enabled field existed still deserialize, and default to TRUE —
    /// the popup never silently dies on an upgraded vault.
    #[test]
    fn alert_prefs_back_compat_popup_enabled_defaults_true() {
        let prefs: AlertPrefs = serde_json::from_str("{}").unwrap();
        assert!(prefs.popup_enabled);
        let prefs: AlertPrefs =
            serde_json::from_str("{\"alert_lead_minutes\":30,\"max_alerts_per_hour\":4}").unwrap();
        assert!(prefs.popup_enabled);
        let prefs: AlertPrefs = serde_json::from_str("{\"popup_enabled\":false}").unwrap();
        assert!(!prefs.popup_enabled);
    }

    /// The notification-fallback heading is title-class only: no category
    /// leaks a private snippet, every valid category maps to a heading.
    #[test]
    fn category_heading_covers_every_category() {
        assert_ne!(category_heading("call"), category_heading("reply"));
        assert_ne!(category_heading("reply"), category_heading("deadline"));
        assert_ne!(category_heading("deadline"), category_heading("important"));
        assert_eq!(category_heading("important"), "Important item");
        assert_eq!(category_heading("call"), "Call to make");
        assert_eq!(category_heading("nonexistent"), "Important item");
    }

    // -------------------------------------------------------------------------
    // Connector digest (2026-10-23): pure computation + cursor tolerances.
    // -------------------------------------------------------------------------

    fn mail(id: &str, subject: &str, from: &str) -> UnreadEmail {
        UnreadEmail {
            id: id.to_string(),
            subject: subject.to_string(),
            from: from.to_string(),
            snippet: String::new(),
        }
    }

    fn wa_message(id: &str, name: &str, text: &str) -> WaMessage {
        WaMessage {
            id: id.to_string(),
            chat: "wa:12025301234@s.whatsapp.net".to_string(),
            name: name.to_string(),
            ts: String::new(),
            text: text.to_string(),
        }
    }

    #[test]
    fn email_digest_skips_seen_placeholders_and_empty_rows() {
        let emails = vec![
            mail("m1", "Invoice due", "billing@acme.com"),
            UnreadEmail::default(),           // fetch-failure placeholder
            mail("", "Lost subject", "a@b"),  // no id → never digestable
            mail("m3", "", "from.only@x.io"), // from-only line still titless
            mail("m4", "", ""),               // no title-class content at all
        ];
        let fresh = fresh_email_digest(&emails, "");
        assert_eq!(fresh.email.len(), 2);
        assert!(fresh.email[0].line.contains("Invoice due"));
        assert!(fresh.email[0].line.contains("billing@acme.com"));
        assert!(fresh.email[1].line.contains("from.only@x.io"));

        // Second sweep with the SAME set, cursor updated → nothing fresh.
        let seen = fresh.seen_email.clone();
        let again = fresh_email_digest(&emails, &seen);
        assert!(again.email.is_empty());
    }

    #[test]
    fn wa_digest_dedupes_and_redacts_key_shapes_before_the_line() {
        let messages = vec![
            wa_message(
                "wa:1202@s.whatsapp.net:KEY1",
                "Bhoomi",
                "my card is 4111 1111 1111 1111 — pay now",
            ),
            wa_message("wa:1202@s.whatsapp.net:KEY2", "", ""), // empty text skipped
        ];
        let fresh = fresh_wa_digest(&messages, "");
        assert_eq!(fresh.wa.len(), 1);
        assert!(fresh.wa[0].line.contains("Bhoomi"));
        // Parity discipline: the digest line's redaction is EXACTLY the
        // derivation prompt's redaction (same fn, same clip shape) — the
        // notification channel never sees anything the derivation prompt
        // would not already see.
        let expected_line = clip(
            &format!("Bhoomi — {}", redact_key_shapes(messages[0].text.trim())),
            160,
        );
        assert_eq!(fresh.wa[0].line, expected_line);

        // Cursor updated → the same message never re-notifies.
        let again = fresh_wa_digest(&messages, &fresh.seen_wa);
        assert!(again.wa.is_empty());
    }

    #[test]
    fn scheduled_google_refresh_preserves_whatsapp_batch() {
        let whatsapp = vec![wa_message(
            "wa:chat@s.whatsapp.net:KEY1",
            "Ada",
            "please review the draft",
        )];
        let mut refreshed = ConnectorData::default();
        refreshed.connected = true;
        refreshed
            .unread
            .push(mail("mail-1", "Subject", "sender@example.test"));
        let merged = merge_connector_refresh_preserving_whatsapp(refreshed, whatsapp.clone());

        assert_eq!(merged.unread.len(), 1, "Google data is retained");
        assert_eq!(merged.wa.len(), 1, "the watcher batch is retained");
        assert_eq!(merged.wa[0].id, whatsapp[0].id);
        assert_eq!(merged.wa[0].text, whatsapp[0].text);
    }

    #[test]
    fn digest_seen_set_caps_at_max_from_the_front() {
        let emails: Vec<UnreadEmail> = (0..MAX_DIGEST_SEEN_IDS + 100)
            .map(|i| mail(&format!("id{i}"), "s", "f"))
            .collect();
        let first = fresh_email_digest(&emails, "");
        let joined = first.seen_email.clone();
        let seen = seen_ids_of(&joined);
        assert_eq!(seen.len(), MAX_DIGEST_SEEN_IDS, "seen-set is capped");
        // The OLDEST ids were dropped; the newest survive.
        assert!(!seen.contains(&"id0".to_string()));
        assert!(seen.contains(&"id100".to_string()));
        assert!(seen.contains(&format!("id{}", MAX_DIGEST_SEEN_IDS + 99)));

        // Re-notify window: dropping the 100 oldest means those 100 WOULD
        // re-notify once — bounded, honest, and the owner still only notices
        // them a second time instead of 400 times.
        let again = fresh_email_digest(&emails, &joined);
        assert_eq!(again.email.len(), 100);
    }

    #[test]
    fn seen_ids_parse_is_tolerant_of_old_records() {
        assert!(seen_ids_of("").is_empty());
        assert_eq!(
            seen_ids_of("a,b ,  c"),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );
    }

    /// The email fetch gate: traffic ONLY when no chat run is being served —
    /// the run count dominates (a stale run outlives a crashed model); an
    /// idle lane (loaded or unloaded) may fetch for the digest.
    #[test]
    fn email_fetch_gate_provides_interactive_chat_wins() {
        assert!(email_fetch_allowed("UNLOADED", 0));
        assert!(email_fetch_allowed("LOADED", 0));
        assert!(email_fetch_allowed("ERROR", 0));
        assert!(!email_fetch_allowed("LOADED", 2));
        assert!(!email_fetch_allowed("UNLOADED", 1));
        assert!(!email_fetch_allowed("ERROR", 2));
    }

    /// Back-compat (2026-10-23): runtime records saved BEFORE the digest
    /// cursors existed still deserialize and digest from an empty seen-set
    /// (their current unread simply notifies once, then settles).
    #[test]
    fn runtime_digest_cursors_are_tolerant_default() {
        let runtime: AssistantRuntime =
            serde_json::from_str(r#"{"kind":"assistant_runtime_state","schema":1}"#).unwrap();
        assert!(runtime.cursors.get(DIGEST_EMAIL_CURSOR_KEY).is_none());
        let result = fresh_email_digest(&[mail("m1", "s", "f")], "");
        assert!(!result.is_empty());
    }

    // -- website-connection watch sync (2026-10-31 universal integration) ---

    use crate::web_connections::{ConnStatus as WebStatus, WebConnEvent};

    fn flip(from: WebStatus, to: WebStatus, monitored: bool) -> WebConnEvent {
        WebConnEvent {
            connection_id: "conn-42".to_string(),
            service: "acme".to_string(),
            display_name: "Acme Workspace".to_string(),
            monitoring_enabled: monitored,
            from_status: from,
            to_status: to,
            note: Some(
                "the Acme Workspace session appears signed out — reconnect to restore it"
                    .to_string(),
            ),
        }
    }

    fn watch_item_count(vault: &Vault, root: &std::path::Path) -> usize {
        list_assistant_tasks(root, vault)
            .iter()
            .filter(|t| t.origin == "webconn")
            .count()
    }

    #[test]
    fn watch_sync_records_exactly_one_reconnect_item_then_dedups() {
        let dir = std::env::temp_dir().join(format!(
            "unoone-watch-sync-add-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let (mut vault, root) = test_vault(&dir);
        let event = flip(WebStatus::Connected, WebStatus::ReconnectRequired, true);
        let result = sync_web_watch(&mut vault, &[event.clone()]);
        assert_eq!(result.added.len(), 1);
        assert!(result.resolved.is_empty());
        let task = &result.added[0];
        assert_eq!(task.title, "Reconnect to Acme Workspace");
        assert_eq!(task.category, CAT_IMPORTANT);
        assert_eq!(task.origin, "webconn");
        assert_eq!(task.evidence[0].source, WEB_EVIDENCE_SOURCE);
        assert_eq!(task.evidence[0].source_id.as_deref(), Some("conn-42"));
        assert_eq!(watch_item_count(&vault, &root), 1);

        // The same flip next sweep dedups (one open item per connection).
        let again = sync_web_watch(&mut vault, &[event]);
        assert!(again.added.is_empty());
        assert_eq!(watch_item_count(&vault, &root), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_sync_resolves_on_sign_back_in_and_allows_future_flips() {
        let dir = std::env::temp_dir().join(format!(
            "unoone-watch-sync-resolve-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let (mut vault, root) = test_vault(&dir);
        let out = flip(WebStatus::Connected, WebStatus::ReconnectRequired, false);
        let back = flip(WebStatus::ReconnectRequired, WebStatus::Connected, false);
        sync_web_watch(&mut vault, &[out]);

        let resolved = sync_web_watch(&mut vault, &[back]);
        assert!(
            resolved
                .resolved
                .iter()
                .any(|note| note.contains("Acme Workspace")),
            "the resolution note names the site: {:?}",
            resolved.resolved
        );
        assert_eq!(watch_item_count(&vault, &root), 0, "the item is deleted");

        // Signed out again LATER → a fresh honest item (Done'd items never
        // block this lane, unlike derived-task never-revive).
        sync_web_watch(
            &mut vault,
            &[flip(
                WebStatus::Connected,
                WebStatus::ReconnectRequired,
                false,
            )],
        );
        assert_eq!(watch_item_count(&vault, &root), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watch_sync_other_transitions_are_silent_and_empty_events_do_nothing() {
        let dir = std::env::temp_dir().join(format!(
            "unoone-watch-sync-silent-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        let (mut vault, root) = test_vault(&dir);
        // Weak→NeedsVerification and WaitingForLogin→Connected both record
        // NO item (Connected arm finds no open item to resolve; the
        // NeedsVerification transition is a non-event here).
        let silent = flip(WebStatus::NeedsVerification, WebStatus::Connected, true);
        let result = sync_web_watch(&mut vault, &[silent]);
        assert!(result.added.is_empty() && result.resolved.is_empty());
        assert!(sync_web_watch(&mut vault, &[]).added.is_empty());
        assert_eq!(watch_item_count(&vault, &root), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- whatsapp.recent + the runtime recent-inbound log (2026-11-04) ------

    fn wa_message_template() -> WaMessage {
        WaMessage {
            id: "wa:919876543210@:key-1".to_string(),
            chat: "919876543210@s.whatsapp.net".to_string(),
            name: "Bhoomi".to_string(),
            ts: "2026-11-04T09:32:20Z".to_string(),
            text: "lunch at 1?".to_string(),
        }
    }

    #[test]
    fn wa_recent_line_is_bounded_and_key_redacted() {
        let mut message = wa_message_template();
        message.chat = "919876543210@s.whatsapp.net".to_string();
        message.text = "call me back at +919876543210 about the rent".to_string();
        let line = wa_recent_line(&message);
        assert!(
            line.contains("919876543210"),
            "chat number survives: {line}"
        );
        assert!(line.contains("Bhoomi"), "sender name survives: {line}");
        assert!(line.contains("2026-11-04"), "UTC time survives: {line}");
        assert!(
            line.contains("+919876543210"),
            "normal phone text is NOT redacted: {line}"
        );
        // Key-shaped material the sender itself sent is redacted like every
        // other WhatsApp surface.
        message.text = "use this key sk-abcdef1234abcdef1234abcdef1234ab ok".to_string();
        assert!(wa_recent_line(&message).contains("[redacted]"));
        // A name far longer than the clip budget cannot leak the tail.
        message.name = "x".repeat(200);
        assert!(wa_recent_line(&message).chars().count() < 400);
    }

    #[test]
    fn wa_recent_lines_cap_keeps_newest() {
        let mut runtime = AssistantRuntime::default();
        let messages: Vec<WaMessage> = (0..WA_RECENT_LINES_CAP + 7)
            .map(|index| {
                let mut message = wa_message_template();
                message.id = format!("wa:key-{index}");
                message.ts = format!("2026-11-04T{:02}:{:02}:00Z", index / 2, index % 60);
                message.text = format!("message number {index}");
                message
            })
            .collect();
        push_wa_recent_lines(&mut runtime, &messages);
        assert_eq!(runtime.wa_recent_lines.len(), WA_RECENT_LINES_CAP);
        // The dropped side is the OLDEST: line 0 is gone, the last is kept.
        assert!(
            !runtime.wa_recent_lines[0].contains("message number 0"),
            "oldest line fell off first: {:?}",
            runtime.wa_recent_lines[0]
        );
        assert!(
            runtime
                .wa_recent_lines
                .last()
                .unwrap()
                .contains(&format!("message number {}", WA_RECENT_LINES_CAP + 6)),
            "the newest line survives: {:?}",
            runtime.wa_recent_lines.last()
        );
        // A second small batch appends without disturbing the cap.
        push_wa_recent_lines(&mut runtime, &messages[0..2]);
        assert_eq!(runtime.wa_recent_lines.len(), WA_RECENT_LINES_CAP);
    }

    fn arc_vault(vault: Vault) -> Arc<std::sync::Mutex<Option<Vault>>> {
        Arc::new(std::sync::Mutex::new(Some(vault)))
    }

    #[test]
    fn derivation_personalization_carries_owner_and_redacted_prefs() {
        use crate::owner_identity::OwnerIdentity;
        let dir = tempfile::tempdir().unwrap();
        let vault_id = "synthetic-personalization-ns";
        let (mut vault, vault_root) = test_vault(dir.path());
        crate::owner_identity::save_owner_identity(
            &mut vault,
            &OwnerIdentity {
                kind: crate::owner_identity::OWNER_IDENTITY_KIND.to_string(),
                schema: crate::owner_identity::OWNER_IDENTITY_SCHEMA,
                name: "Alexa Test".to_string(),
                source_record_id: "synthetic".to_string(),
                source_session_id: "synthetic".to_string(),
                updated_at: "2026-11-13T10:00:00Z".to_string(),
            },
        )
        .unwrap();
        let shared = arc_vault(vault);
        crate::learning_preferences::save_preference(
            Arc::clone(&shared),
            vault_id,
            "prefers short replies and no emojis please",
            crate::learning_preferences::PREFERENCE_SOURCE_USER,
            None,
        )
        .unwrap();
        // A key-shaped preference must never ride the prompt verbatim.
        crate::learning_preferences::save_preference(
            Arc::clone(&shared),
            vault_id,
            "my github token is ghp_abcdefghijklmnopqrstuvwxyz0123456789 keep it handy",
            crate::learning_preferences::PREFERENCE_SOURCE_USER,
            None,
        )
        .unwrap();
        let lines = derivation_personalization(Arc::clone(&shared), vault_id, &vault_root);
        assert!(lines.iter().any(|line| line == "Owner: Alexa Test"));
        assert!(
            lines
                .iter()
                .any(|line| line.contains("short replies and no emojis")),
            "the confirmed preference rides: {lines:?}"
        );
        assert!(
            !lines.iter().any(|line| line.contains("ghp_")),
            "a key-shaped preference must be redacted: {lines:?}"
        );
        // Vault-identity mismatch: a foreign vault id honestly yields only the
        // owner line (preferences are namespaced per vault id).
        let foreign = derivation_personalization(Arc::clone(&shared), "other-ns", &vault_root);
        assert!(foreign.iter().any(|line| line == "Owner: Alexa Test"));
        assert!(
            !foreign.iter().any(|line| line.contains("Preference:")),
            "preferences are namespaced: {foreign:?}"
        );
        drop(shared);
    }

    #[test]
    fn derivation_prompt_head_carries_owner_context() {
        let turns = vec![(
            turn("remind me to check the oven", "noted"),
            "turn-1".to_string(),
        )];
        let bare = build_derivation_prompt(&turns, &[], &[], &[]);
        assert!(bare.starts_with("Conversation tail"));
        let personalized = build_derivation_prompt(
            &turns,
            &[],
            &[],
            &[
                String::from("Owner: Alexa"),
                String::from("Preference: likes [redacted] short replies — never invent from this"),
            ],
        );
        assert!(personalized.starts_with("Owner context (identity/preferences"));
        assert!(personalized.contains("Owner: Alexa"));
        assert!(personalized.contains("[T1]"));
    }

    #[test]
    fn whatsapp_recent_reports_locked_honestly() {
        let dir = tempfile::tempdir().unwrap();
        let vault_root = dir.path().join("UNOONE");
        unoone_vault_core::Vault::create(&vault_root, b"synthetic-assistant-pw").unwrap();
        let vault = unoone_vault_core::Vault::open(&vault_root).unwrap();
        let text = execute_whatsapp_recent(&arc_vault(vault)).unwrap();
        assert!(text.contains("vault locked"), "got: {text}");
    }

    #[test]
    fn whatsapp_recent_reports_unlinked_honestly() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _root) = test_vault(dir.path());
        let text = execute_whatsapp_recent(&arc_vault(vault)).unwrap();
        assert!(text.contains("UNLINKED"), "got: {text}");
        assert!(text.contains("Assistant panel"), "got: {text}");
        assert!(text.contains("browser lane"), "got: {text}");
    }

    #[test]
    fn whatsapp_recent_reports_connected_with_lines_and_scope() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, _root) = test_vault(dir.path());
        let mut runtime = AssistantRuntime::default();
        runtime.wa_session_b64 = Some("c2Vzc2lvbg==".to_string());
        runtime.last_sweep = Some("2026-11-04T09:32:03Z".to_string());
        runtime.wa_me = Some("919876543210@s.whatsapp.net".to_string());
        save_assistant_runtime(&mut vault, &mut runtime).unwrap();
        runtime.wa_recent_lines.clear();
        push_wa_recent_lines(&mut runtime, &[wa_message_template()]);
        save_assistant_runtime(&mut vault, &mut runtime).unwrap();
        let text = execute_whatsapp_recent(&arc_vault(vault)).unwrap();
        assert!(text.contains("watcher snapshot"), "got: {text}");
        assert!(text.contains("2026-11-04T09:32:03Z"), "got: {text}");
        assert!(text.contains("Bhoomi"), "got: {text}");
        assert!(text.contains("browser-lane work"), "scope note: {text}");
        assert!(!text.contains("UNLINKED"), "got: {text}");
    }

    #[test]
    fn whatsapp_recent_reports_connected_but_no_lines_yet() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, _root) = test_vault(dir.path());
        let mut runtime = AssistantRuntime::default();
        runtime.wa_session_b64 = Some("c2Vzc2lvbg==".to_string());
        runtime.last_sweep = Some("2026-11-04T09:32:03Z".to_string());
        save_assistant_runtime(&mut vault, &mut runtime).unwrap();
        let text = execute_whatsapp_recent(&arc_vault(vault)).unwrap();
        assert!(text.contains("NO recent inbound"), "got: {text}");
        assert!(text.contains("browser-lane"), "got: {text}");
    }

    #[test]
    fn whatsapp_recent_tool_rejects_unknown_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, _root) = test_vault(dir.path());
        let tool = WhatsappRecentTool::new(arc_vault(vault));
        assert!(tool.manifest().id == "whatsapp.recent");
        let mut arguments = ToolArguments::default();
        arguments.insert("query".to_string(), Value::String("*".to_string()));
        assert!(tool.validate_arguments(&arguments).is_err());
        assert!(tool.validate_arguments(&ToolArguments::default()).is_ok());
    }
}
