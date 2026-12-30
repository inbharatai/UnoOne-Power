//! Active task ledger — P0 conversation continuity round (2026-11-16).
//!
//! The audited failure (owner transcript, P47 plan): a 5000-word article task
//! was established in a conversation, then the two truncation layers and the
//! harness-side prompt replay shed the establishing turns; the model re-asked
//! for the topic repeatedly, wrote the WRONG deliverable (a prior session's
//! "architectural blueprint" material displaced it), and reported completion
//! it never verified. The outcome ledger (see `outcome_ledger.rs`) only
//! records parks AFTER failure — it has no concept of the CURRENT task.
//!
//! This module is that missing concept: the host (not the model) records the
//! user's own verbatim task text the moment a task-shaped full-access run
//! happens, keeps it current across turns and model switches, and re-injects
//! it as a bounded, turn-anchored rider whenever the next request is
//! continuation-shaped ("proceed / finish it / dive in / stop asking").
//!
//! HONESTY CONTRACT
//! ----------------
//! - The goal text is the USER'S verbatim request (clipped), copied by the
//!   harness — never a model summary, never an invention.
//! - Interrupted is set on EVERY stopped/failed run of the task's
//!   conversation, including a cancel with zero tool-call attempts (the
//!   audited gap where a cancel erased all record). The task is never lost;
//!   it resumes with its original goal.
//! - Completed is recorded only after a host-owned, task-specific verifier
//!   accepts the outcome — never from a model-authored closure marker or
//!   prose claim. Abandonment is a distinct state and requires explicit
//!   user intent.
//! - This ledger is authoritative for the CURRENT task, in contrast to the
//!   PARKED-goal briefing leg (fenced, advisory, HEAD). The two fixes from
//!   the 2026-10-24 stale-search round stay intact: old tasks are never
//!   re-opened unasked; this rider names the one task the current request's
//!   continuation wording points at.
//!
//! STORAGE: same singleton vault-record discipline as the outcome ledger —
//! one fixed record id, tombstoned/oversized/malformed records retained and
//! never reset, a locked vault pauses the module silently.

use crate::assistant::{clip, redact_key_shapes};
use inbharat_harness_core::{
    Failure, HarnessResult, Tool, ToolArguments, ToolContext, ToolManifest, ToolOutput,
};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use unoone_vault_core::{Record, RecordType, Vault};

pub const ACTIVE_TASK_RECORD_ID: &str = "b3e8f1a2-5c47-4d29-9a6e-72f0c41d58b6";
pub const ACTIVE_TASK_KIND: &str = "chat_active_task";
pub const ACTIVE_TASK_SCHEMA: u32 = 1;
// A v1 reader would silently drop action receipts on its next ledger write.
// Keep untouched ledgers at v1; once promoted, old readers must hold.
const ACTION_RECEIPT_SCHEMA: u32 = 2;

/// Bounded by construction; the newest eligible task is the injected one and
/// older active tasks are never silently deleted to fit.
const MAX_TASKS: usize = 8;
const RECORD_MAX_BYTES: usize = 64 * 1024;
const GOAL_CLIP: usize = 300;
/// Each folded refinement is bounded on its own so two long refinements
/// still leave room for the original goal inside GOAL_CLIP.
const REFINE_CLIP: usize = 170;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActiveTaskStatus {
    /// The task-shaped run happened and nothing ended it.
    Active,
    /// A stopped/failed run (including a zero-attempt cancel) hit this
    /// task's conversation; the goal text still stands.
    Interrupted,
    /// A task-specific host verifier accepted the requested outcome.
    Completed,
    /// The user explicitly asked to abandon/stop tracking this task.
    Abandoned,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveTask {
    pub id: String,
    pub status: ActiveTaskStatus,
    /// The user's task-establishing request, verbatim, clipped.
    pub goal: String,
    pub conversation_id: String,
    /// The destination artifact the task's run actually wrote (verified),
    /// when known — the rider may name it so the next turn keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    /// Host-owned progress for a bounded long-document job. Optional so old
    /// active-task records remain readable without a schema migration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_job: Option<DocumentJobState>,
    /// Discriminator only. Status remains the single verdict authority.
    #[serde(default)]
    surface: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    form08: Option<journal08::Position>,
    pub full_access: bool,
    pub created_at: String,
    pub updated_at: String,
}

/// Durable progress for sectioned text/document writes. The model may propose
/// chunks, but completion is owned by this state plus final disk readback.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DocumentJobState {
    // Never derive a checkpoint from display text. Legacy unbound jobs fail closed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub binding: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_words: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_sections: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ordered_titles: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ordered_phrases: Vec<String>,
    #[serde(default)]
    pub matched_phrases: u16,
    #[serde(default)]
    pub reference_floor: u16,
    #[serde(default)]
    pub reference_markers: u16,
    // Legacy jobs cannot establish that the request was purely structural.
    #[serde(default)]
    pub structure_only: bool,
    #[serde(default)]
    pub completed_sections: u16,
    #[serde(default)]
    pub written_words: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_job_sha256: Option<String>,
    #[serde(default)]
    pub next_section: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActiveTaskLedger {
    kind: String,
    schema: u32,
    vault_id: String,
    tasks: Vec<ActiveTask>,
    // Independent of task eviction: dispatch can precede first goal capture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending09: Vec<journal08::Intent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    reconciled09: Vec<journal08::Reconciled>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    action_receipts09: Vec<journal08::ActionReceipt>,
    updated_at: String,
}

impl ActiveTaskLedger {
    fn fresh(vault_id: &str) -> Self {
        Self {
            kind: ACTIVE_TASK_KIND.to_owned(),
            schema: ACTIVE_TASK_SCHEMA,
            vault_id: vault_id.to_owned(),
            tasks: Vec::new(),
            pending09: Vec::new(),
            reconciled09: Vec::new(),
            action_receipts09: Vec::new(),
            updated_at: chrono::Utc::now().to_rfc3339(),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Loader mirrors `outcome_ledger::load_ledger` exactly: a refused ledger is
/// retained (never reset), a locked vault pauses the module.
fn load_ledger(vault: &mut Vault) -> Result<ActiveTaskLedger, String> {
    let vault_id = vault
        .vault_id()
        .ok_or_else(|| "vault locked; active task ledger paused".to_owned())?
        .to_owned();
    let path = vault
        .vault_root()
        .join("VAULT/records")
        .join(format!("{ACTIVE_TASK_RECORD_ID}.enc.json"));
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() || meta.len() > (4 * RECORD_MAX_BYTES) as u64 {
                return Err("active task envelope invalid; retained without reset".into());
            }
            let (record, bytes) = vault
                .read_record(ACTIVE_TASK_RECORD_ID)
                .map_err(|_| "cannot authenticate active task ledger; retained")?;
            if record.tombstone || bytes.len() > RECORD_MAX_BYTES {
                return Err("active task tombstoned or oversized; retained".into());
            }
            let ledger: ActiveTaskLedger = serde_json::from_slice(&bytes)
                .map_err(|_| "active task ledger malformed; retained".to_string())?;
            if ledger.kind != ACTIVE_TASK_KIND
                || !matches!(ledger.schema, ACTIVE_TASK_SCHEMA | ACTION_RECEIPT_SCHEMA)
                || ((ledger.schema == ACTIVE_TASK_SCHEMA) != ledger.action_receipts09.is_empty())
                || ledger.action_receipts09.len() > journal08::MAX_ACTION_RECEIPTS
                || ledger.vault_id != vault_id
                || ledger.pending09.len() > MAX_TASKS
                || ledger.reconciled09.len() > MAX_TASKS
                || ledger.tasks.len() > MAX_TASKS * 2
            {
                return Err("active task binding/bound mismatch; retained".into());
            }
            Ok(ledger)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(ActiveTaskLedger::fresh(&vault_id))
        }
        Err(_) => Err("active task ledger inaccessible; no reset".into()),
    }
}

fn save_ledger(vault: &mut Vault, ledger: &ActiveTaskLedger) -> Result<(), String> {
    let bytes =
        serde_json::to_vec(ledger).map_err(|e| format!("active task encode failed: {e}"))?;
    if ledger.tasks.len() > MAX_TASKS * 2 || bytes.len() > RECORD_MAX_BYTES {
        return Err("active task over bound; nothing saved".into());
    }
    // Reserve terminal space before any guarded dispatch. Task updates cannot
    // consume space needed to resolve already live claims.
    if !journal08::receipt_capacity(ledger, bytes.len(), RECORD_MAX_BYTES) {
        return Err("action receipt capacity exhausted; nothing saved".into());
    }
    let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
    record.record_id = ACTIVE_TASK_RECORD_ID.into();
    vault
        .write_record(record, &bytes)
        .map_err(|e| format!("active task write failed: {e}"))
}

// ---------------------------------------------------------------------------
// Pure gates
// ---------------------------------------------------------------------------

/// Continuation-shaped continuation phrasing gate. Whole-word/whole-phrase
/// tokens (NOT the outcome ledger's looser substring gate) so a topical
/// question ("what procedure to apply for...") can never match "proceed".
/// A false negative costs nothing (today's behavior); a false positive is
/// bounded by the rider's own "serve the new request" clause.
///
/// Deliberately EXCLUDES bare "ok/okay/yes/sure" acknowledgments: alone they
/// carry no continuation intent.
pub fn continuation_shaped(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    normalized.trim() == "complete"
        || CONTINUATION_PHRASES
            .iter()
            .any(|phrase| normalized.contains(&format!(" {phrase} ")))
}

/// Capture an explicit document floor or an artifact
/// noun and a scope/size cue so trivial "write a note" turns are not
/// captured. Precision over recall — a missed capture costs nothing (history
/// and the outcome ledger still work); a false capture would inject a stale
/// goal on later continue turns.
pub fn task_shaped(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    let noun = TASK_NOUNS
        .iter()
        .any(|noun| normalized.contains(&format!(" {noun} ")));
    let scope = TASK_SCOPE_CUES
        .iter()
        .any(|cue| normalized.contains(&format!(" {cue} ")));
    (noun && scope) || document_job_for_goal(message).is_some()
}

/// Extract a requested word floor from user wording such as "4000 words" or
/// "4,000-word essay". This is intentionally a narrow deterministic parser:
/// a missing floor means the normal short-document path stays unchanged.
pub fn requested_word_floor(message: &str) -> Option<u32> {
    let tokens: Vec<String> = message
        .split_whitespace()
        .map(|token| token.to_ascii_lowercase())
        .collect();
    let mut requested = None;
    for (index, token) in tokens.iter().enumerate() {
        let compact = token.replace(',', "");
        if let Some(word_pos) = compact.find("word") {
            let prefix = compact[..word_pos].trim_matches(|ch: char| !ch.is_ascii_digit());
            if !prefix.is_empty() && prefix.chars().all(|ch| ch.is_ascii_digit()) {
                if let Ok(value) = prefix.parse::<u32>() {
                    requested = Some(value);
                }
            }
        }
        let numeric = token.trim_matches(|ch: char| !ch.is_ascii_digit() && ch != ',');
        if !numeric.is_empty()
            && numeric.chars().all(|ch| ch.is_ascii_digit() || ch == ',')
            && tokens
                .get(index + 1)
                .is_some_and(|next| next.starts_with("word"))
        {
            if let Ok(value) = numeric.replace(',', "").parse::<u32>() {
                requested = Some(value);
            }
        }
    }
    requested
}

/// Extract a requested section floor from wording such as "7 sections".
pub fn requested_section_floor(message: &str) -> Option<u16> {
    let tokens: Vec<String> = message
        .split_whitespace()
        .map(|token| token.to_ascii_lowercase())
        .collect();
    for (index, token) in tokens.iter().enumerate() {
        let numeric = token.trim_matches(|ch: char| !ch.is_ascii_digit() && ch != ',');
        if numeric.is_empty()
            || !numeric.chars().all(|ch| ch.is_ascii_digit() || ch == ',')
            || !tokens
                .get(index + 1)
                .is_some_and(|next| next.starts_with("section"))
        {
            continue;
        }
        if let Ok(value) = numeric.replace(',', "").parse::<u16>() {
            return Some(value);
        }
    }
    None
}

/// Narrow literal outline grammar. Never infer the requested order from model output.
/// Keep only bounded redacted titles, independently of the clipped display goal.
const TITLE_TAGS: &[&str] = &[
    "sections:",
    "headings:",
    "outline:",
    "sections in order:",
    "sections titled:",
    "section titles:",
];
const PHRASE_TAGS: &[&str] = &[
    "required phrases:",
    "must include:",
    "cover in order:",
    "include in order:",
    "in this order:",
];

fn literal_list(message: &str, tags: &[&str]) -> Vec<String> {
    let lower = message.to_ascii_lowercase();
    let Some(start) = tags
        .iter()
        .filter_map(|tag| lower.find(*tag).map(|i| i + tag.len()))
        .min()
    else {
        return vec![];
    };
    let tail = &lower[start..];
    let end = TITLE_TAGS
        .iter()
        .chain(PHRASE_TAGS)
        .chain(["references:", "sources:", "\n\n"].iter())
        .filter_map(|tag| tail.find(*tag))
        .min()
        .unwrap_or(tail.len());
    let raw = message[start..start + end].trim();
    if raw.len() > 2048 {
        return vec![];
    }
    // Split before redaction: the generic redactor flattens newlines.
    let parts: Vec<_> = raw
        .split([',', ';', '\n', '|'])
        .map(|s| {
            let item = s.trim().trim_start_matches(['-', '*', '•']).trim();
            let item = item.strip_prefix("and ").unwrap_or(item);
            let item = item
                .split_once(['.', ')'])
                .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .map_or(item, |(_, t)| t);
            redact_goal_text(item.trim().trim_matches(['"', '“', '”', '.']))
        })
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() > 32
        || parts
            .iter()
            .any(|p| p.len() > 120 || p.contains("[redacted]"))
    {
        vec![]
    } else {
        parts
    }
}

fn reference_floor(message: &str) -> u16 {
    let normalized = normalize_tokens(message);
    let mut prev = "";
    let mut floor = 0;
    for token in normalized.split_whitespace() {
        if matches!(
            token,
            "sources"
                | "references"
                | "citations"
                | "bibliography"
                | "cite"
                | "cited"
                | "sourced"
                | "citation"
                | "reference"
                | "source"
        ) && !matches!(prev, "no" | "without")
        {
            floor = floor.max(prev.parse::<u16>().unwrap_or(1));
        }
        prev = token;
    }
    floor
}

pub fn document_job_for_goal(message: &str) -> Option<DocumentJobState> {
    let words = requested_word_floor(message);
    let sections = requested_section_floor(message);
    let ordered_titles = literal_list(message, TITLE_TAGS);
    let ordered_phrases = literal_list(message, PHRASE_TAGS);
    let reference_floor = reference_floor(message);
    let normalized = normalize_tokens(message);
    let doc_request = [
        "document",
        "docx",
        "pdf",
        "essay",
        "report",
        "paper",
        "article",
        "guide",
        "thesis",
        "whitepaper",
        "proposal",
        "md",
        "txt",
    ]
    .iter()
    .any(|n| normalized.contains(&format!(" {n} ")))
        && [
            "write", "draft", "create", "prepare", "generate", "save", "make", "compose", "extend",
            "add", "include", "revise", "update",
        ]
        .iter()
        .any(|v| normalized.contains(&format!(" {v} ")));
    let lower = message.to_ascii_lowercase();
    let topical = ["write", "draft", "compose", "prepare", "generate"]
        .iter()
        .any(|verb| normalized.contains(&format!(" {verb} ")))
        && [
            "about", "on", "covering", "compare", "explain", "analyze", "discuss",
        ]
        .iter()
        .any(|cue| normalized.contains(&format!(" {cue} ")));
    let explicit = reference_floor > 0
        || words.is_some()
        || sections.is_some()
        || TITLE_TAGS
            .iter()
            .chain(PHRASE_TAGS)
            .any(|tag| lower.contains(*tag));
    if !(words.is_some_and(|n| n > 700)
        || sections.is_some_and(|n| n > 1)
        || (doc_request && (topical || explicit)))
    {
        return None;
    }
    let target_sections = sections
        .unwrap_or_default()
        .max(ordered_titles.len() as u16);
    // A purely structural request has a small closed vocabulary. Any topic,
    // filename, authoring constraint, or unparsed requirement needs review.
    let structure_only = sections.is_some()
        && normalized.split_whitespace().all(|word| {
            word.bytes().all(|b| b.is_ascii_digit())
                || matches!(
                    word,
                    "write"
                        | "draft"
                        | "create"
                        | "make"
                        | "generate"
                        | "a"
                        | "an"
                        | "the"
                        | "document"
                        | "with"
                        | "sections"
                        | "section"
                        | "words"
                        | "word"
                        | "and"
                        | "in"
                        | "at"
                        | "least"
                        | "please"
                )
        });
    Some(DocumentJobState {
        target_words: words,
        target_sections: (target_sections > 0).then_some(target_sections),
        ordered_titles,
        ordered_phrases,
        reference_floor,
        structure_only,
        next_section: 1,
        ..DocumentJobState::default()
    })
}

/// Refinement-shaped gate (2026-11-16 live walk, owner acceptance test 2).
/// A turn that EDITS the work already in flight ("Add a section on energy
/// storage and critical minerals to the plan.") is neither
/// continuation-shaped (an edit carries its own content) nor a NEW capture.
/// Live failure proven on the deployed build: the turn rode NO rider, so the
/// head-advisory semantic archive supplied a different plan ("The Great
/// Energy Transition") instead of modifying the solar outline. Gate = an
/// edit verb + a DEFINITE reference to the standing work. Precision-first,
/// same discipline as the other gates: a missed refinement costs nothing
/// (today's behavior); a false one is bounded by the rider's own
/// "serve the new request if unrelated" clause.
pub fn refinement_shaped(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    let edit_verb = requested_edit_command(&normalized);
    let definite_ref = REFINE_DEFINITE_REFS
        .iter()
        .any(|phrase| normalized.contains(&format!(" {phrase} ")))
        || ARTIFACT_WORDS
            .iter()
            .any(|word| normalized.contains(&format!(" {word} ")))
        || above_artifact_reference(&normalized)
        || explicit_local_path_reference(message);
    (edit_verb && definite_ref) || save_named_artifact_reference(&normalized)
}

/// User feedback that plainly identifies a defect in a prior artifact is an
/// edit request even without an imperative verb (for example, "the site is
/// too basic" or "it's the same old one"). Keep this bounded to a feedback
/// cue plus an artifact/reference so ordinary criticism is not treated as a
/// request to modify files.
pub fn artifact_feedback_shaped(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    let feedback = [
        "too basic",
        "same old",
        "looks the same",
        "still the same",
        "not changed",
        "did not change",
        "didnt change",
        "no image",
        "no graphic",
        "missing",
        "lacks",
        "not enough",
        "not working",
        "does not work",
        "doesnt work",
        "doesn t work",
        "fails to",
        "failed to",
        "did not work",
        "didn t work",
        "did not redesign",
        "didn t redesign",
        "did not update",
        "didn t update",
        "did not rewrite",
        "didn t rewrite",
        "did not save",
        "didn t save",
        "does not have",
        "doesn t have",
        "does not include",
        "doesn t include",
        "not what i asked",
        "not what i wanted",
        "make it better",
        "make this better",
        "make that better",
        "more professional",
        "more polished",
        "more attractive",
        "more engaging",
        "more visual",
    ]
    .iter()
    .any(|cue| normalized.contains(&format!(" {cue} ")));
    let has_artifact_or_reference = ARTIFACT_WORDS
        .iter()
        .any(|word| normalized.contains(&format!(" {word} ")))
        || normalized
            .split_whitespace()
            .any(|word| matches!(word, "it" | "this" | "that" | "same"));
    feedback && has_artifact_or_reference
}

fn requested_edit_command(normalized: &str) -> bool {
    let mut command = normalized.trim();
    // Users commonly stack polite lead-ins ("could you please now redo…").
    // Strip only a small, explicit set repeatedly; do not scan the whole
    // sentence for a verb, which would misread future plans as commands.
    loop {
        let mut stripped = false;
        for lead_in in [
            "please ",
            "now ",
            "just ",
            "can you ",
            "could you ",
            "would you ",
            "will you ",
            "can we ",
            "could we ",
            "go ahead and ",
            "i want you to ",
            "i need you to ",
        ] {
            if let Some(rest) = command.strip_prefix(lead_in) {
                command = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    // Permit ordinary command modifiers without making arbitrary mid-sentence
    // mentions of "rewrite" or "update" actionable.
    loop {
        let mut stripped = false;
        for modifier in [
            "completely ",
            "fully ",
            "properly ",
            "accurately ",
            "beautifully ",
            "professionally ",
            "thoroughly ",
            "substantially ",
            "significantly ",
        ] {
            if let Some(rest) = command.strip_prefix(modifier) {
                command = rest.trim_start();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    let first = command.split_whitespace().next().unwrap_or_default();
    REFINE_VERBS.contains(&first)
        || (first == "make"
            && (command.starts_with("make it ")
                || command.starts_with("make this ")
                || command.starts_with("make that ")
                || command.starts_with("make the ")
                || command.starts_with("make my ")))
        || ["see and ", "inspect and "].iter().any(|prefix| {
            command.strip_prefix(prefix).is_some_and(|rest| {
                let action = rest.split_whitespace().next().unwrap_or_default();
                REFINE_VERBS.contains(&action)
            })
        })
        || [
            "do the implementation",
            "do this implementation",
            "carry out the implementation",
            "apply the implementation",
        ]
        .iter()
        .any(|phrase| command.starts_with(phrase))
}

fn explicit_local_path_reference(message: &str) -> bool {
    let bytes = message.as_bytes();
    bytes.windows(3).any(|window| {
        window[0].is_ascii_alphabetic() && window[1] == b':' && matches!(window[2], b'\\' | b'/')
    }) || message.contains("\\\\")
}

/// A high-precision gate for restoring a prior result from this conversation.
/// Explicit references such as “what you already wrote” work for every task
/// type. Short pronoun follow-ups (“close it”, “save that”) are accepted only
/// when they are not also a self-contained new artifact request. This gate
/// selects context only; the current user message remains the sole instruction.
pub fn references_prior_work(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    if prior_output_reference_shaped(message) {
        return true;
    }
    if task_shaped(message) {
        return false;
    }
    if continuation_shaped(message)
        || refinement_shaped(message)
        || artifact_feedback_shaped(message)
    {
        return true;
    }

    let words: Vec<&str> = normalized.split_whitespace().collect();
    if words.len() > 8 {
        return false;
    }
    let has_reference = words
        .iter()
        .any(|word| matches!(*word, "it" | "that" | "those" | "same"));
    let has_follow_up_action = words.iter().any(|word| {
        matches!(
            *word,
            "save"
                | "saved"
                | "store"
                | "open"
                | "close"
                | "continue"
                | "finish"
                | "extend"
                | "done"
                | "complete"
                | "completed"
                | "finished"
                | "verify"
                | "verified"
                | "status"
                | "edit"
                | "revise"
                | "use"
                | "copy"
                | "send"
                | "replace"
                | "run"
                | "retry"
                | "compare"
                | "translate"
                | "export"
                | "repeat"
                | "fix"
                | "update"
                | "delete"
                | "remove"
                | "read"
                | "show"
        )
    });
    has_reference && has_follow_up_action
}

/// Strong reference to a prior assistant result or task, used to choose an
/// earlier substantive answer instead of the most recent short status reply.
pub fn prior_output_reference_shaped(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    const REFERENCES: &[&str] = &[
        "what you wrote",
        "what you already wrote",
        "what you just wrote",
        "what you said",
        "what you found",
        "what you created",
        "what you built",
        "what you calculated",
        "already wrote",
        "already generated",
        "already created",
        "previous answer",
        "last answer",
        "above answer",
        "previous response",
        "last response",
        "above response",
        "previous result",
        "last result",
        "previous task",
        "earlier task",
        "last task",
        "the above",
        "same as before",
        "pick up where",
    ];
    if REFERENCES
        .iter()
        .any(|phrase| normalized.contains(&format!(" {phrase} ")))
    {
        return true;
    }
    if task_shaped(message) {
        return false;
    }
    if save_named_artifact_reference(&normalized) {
        return true;
    }
    let words: Vec<&str> = normalized.split_whitespace().collect();
    let has_reference = words
        .iter()
        .any(|word| matches!(*word, "it" | "that" | "those"));
    let has_content_action = words.iter().any(|word| {
        matches!(
            *word,
            "save"
                | "saved"
                | "store"
                | "use"
                | "copy"
                | "export"
                | "reuse"
                | "extend"
                | "append"
                | "edit"
                | "revise"
                | "update"
                | "shorten"
                | "expand"
        )
    });
    has_reference && has_content_action
}

/// Whether a referenced result also resumes a tracked task. Generic
/// referents like “close it” use the recent transcript only; they must not
/// pull an older essay or coding goal into a desktop-control request.
pub fn references_active_task(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    if continuation_shaped(message)
        || refinement_shaped(message)
        || prior_output_reference_shaped(message)
    {
        return true;
    }
    let explicit_task = [
        "previous task",
        "earlier task",
        "last task",
        "that task",
        "the task from",
    ]
    .iter()
    .any(|phrase| normalized.contains(&format!(" {phrase} ")));
    if explicit_task {
        return true;
    }
    if !references_prior_work(message) {
        return false;
    }
    let words: Vec<&str> = normalized.split_whitespace().collect();
    let document_action = words.iter().any(|word| {
        matches!(
            *word,
            "save"
                | "saved"
                | "store"
                | "write"
                | "export"
                | "append"
                | "extend"
                | "add"
                | "edit"
                | "revise"
                | "update"
                | "shorten"
                | "expand"
        )
    });
    let document_reference = words.iter().any(|word| {
        matches!(
            *word,
            "it" | "that"
                | "above"
                | "previous"
                | "essay"
                | "report"
                | "document"
                | "file"
                | "draft"
                | "response"
                | "answer"
        )
    });
    document_action && document_reference
}

const ARTIFACT_WORDS: &[&str] = &[
    "article",
    "essay",
    "report",
    "document",
    "doc",
    "paper",
    "draft",
    "story",
    "guide",
    "letter",
    "script",
    "proposal",
    "thesis",
    "presentation",
    "deck",
    "slides",
    "webpage",
    "website",
    "site",
    "page",
    "file",
    "folder",
    "design",
    "implementation",
    "app",
    "application",
    "code",
    "project",
    "form",
    "image",
];

fn save_named_artifact_reference(normalized: &str) -> bool {
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    tokens.iter().enumerate().any(|(index, token)| {
        if !matches!(*token, "save" | "store") {
            return false;
        }
        tokens
            .iter()
            .skip(index + 1)
            .take(4)
            .any(|next| ARTIFACT_WORDS.contains(next))
    })
}

fn above_artifact_reference(normalized: &str) -> bool {
    let tokens: Vec<&str> = normalized.split_whitespace().collect();
    tokens.iter().enumerate().any(|(index, token)| {
        if *token != "above" {
            return false;
        }
        tokens
            .iter()
            .skip(index + 1)
            .take(3)
            .any(|next| ARTIFACT_WORDS.contains(next))
    })
}

const REFINE_VERBS: &[&str] = &[
    "add",
    "include",
    "extend",
    "expand",
    "insert",
    "append",
    "remove",
    "drop",
    "update",
    "revise",
    "rewrite",
    "edit",
    "shorten",
    "trim",
    "rename",
    "replace",
    "reorder",
    "upgrade",
    "improve",
    "refine",
    "redo",
    "rebuild",
    "recreate",
    "regenerate",
    "refresh",
    "overhaul",
    "redraft",
    "revamp",
    "modernize",
    "restructure",
    "reorganize",
    "amend",
    "adjust",
    "retouch",
    "redesign",
    "modify",
    "refactor",
    "rework",
    "polish",
    "enhance",
    "implement",
    "repair",
    "restyle",
    "change",
    "fix",
];

/// "it" alone counts: "add more depth to it" is a refinement of the standing
/// work, the same shape as "finish it"/"complete it" already in
/// CONTINUATION_PHRASES.
const REFINE_DEFINITE_REFS: &[&str] = &[
    "the plan",
    "my plan",
    "this plan",
    "plan you",
    "plan above",
    "the outline",
    "my outline",
    "this outline",
    "the article",
    "my article",
    "this article",
    "the report",
    "my report",
    "this report",
    "the essay",
    "my essay",
    "this essay",
    "above essay",
    "above written essay",
    "previous essay",
    "last essay",
    "the document",
    "my document",
    "this document",
    "the doc",
    "my doc",
    "the paper",
    "my paper",
    "the story",
    "the guide",
    "the letter",
    "the script",
    "the draft",
    "my draft",
    "this draft",
    "the proposal",
    "the presentation",
    "the deck",
    "the slides",
    "the site",
    "my site",
    "this site",
    "the website",
    "my website",
    "this website",
    "the webpage",
    "this webpage",
    "the web page",
    "this web page",
    "the page",
    "this page",
    "the design",
    "this design",
    "the implementation",
    "this implementation",
    "the file",
    "this file",
    "that file",
    "the folder",
    "this folder",
    "the code",
    "this code",
    "the project",
    "this project",
    "the app",
    "this app",
    "the form",
    "this form",
    "the script",
    "this script",
    "the spreadsheet",
    "this spreadsheet",
    "the image",
    "this image",
    "the section",
    "the task",
    "my task",
    "this task",
    "it",
    "that",
];

fn normalize_tokens(message: &str) -> String {
    let mut normalized = String::with_capacity(message.len() + 2);
    normalized.push(' ');
    let mut pending_space = true;
    for ch in message.chars() {
        if ch.is_alphanumeric() {
            pending_space = false;
            normalized.extend(ch.to_lowercase());
        } else if !pending_space {
            normalized.push(' ');
            pending_space = true;
        }
    }
    if !pending_space {
        normalized.push(' ');
    }
    normalized
}

/// Model output cannot decide that its own task has been abandoned. This
/// host-side check accepts only direct user instructions with both a closure
/// verb and an explicit task reference.
pub fn explicit_task_abandon_request(message: &str) -> bool {
    let normalized = normalize_tokens(message);
    const PHRASES: &[&str] = &[
        "abandon this task",
        "abandon the task",
        "cancel this task",
        "cancel my task",
        "forget this task",
        "forget the task",
        "drop this task",
        "drop the task",
        "stop tracking this task",
        "stop tracking the task",
        "mark this task abandoned",
        "mark the task abandoned",
    ];
    PHRASES
        .iter()
        .any(|phrase| normalized.contains(&format!(" {phrase} ")))
}

/// Space-joined lowercase word lists; containment is checked against the
/// space-padded normalization so tokens match whole words only.
const CONTINUATION_PHRASES: &[&str] = &[
    "proceed",
    "go ahead",
    "dive in",
    "dive into it",
    "go on",
    "carry on",
    "carry it forward",
    "take it forward",
    "keep going",
    "continue",
    "continue it",
    "continue this",
    "begin",
    "begin now",
    "start it",
    "start now",
    "resume",
    "finish",
    "finish it",
    "finish this",
    "finish the task",
    "complete it",
    "complete this",
    "complete that",
    "complete the task",
    "get it done",
    "do it",
    "do that",
    "do this",
    "do it now",
    "just do it",
    "go for it",
    "stop asking",
    "no more questions",
    "don t ask me",
    "dont ask me",
];

const TASK_NOUNS: &[&str] = &[
    "article",
    "essay",
    "story",
    "report",
    "guide",
    "blog",
    "post",
    "newsletter",
    "letter",
    "presentation",
    "slides",
    "thesis",
    "whitepaper",
    "document",
    "doc",
    "docx",
    "pdf",
    "paper",
    "proposal",
    "bio",
    "review",
    "analysis",
    "breakdown",
    "tutorial",
    "manual",
    "faq",
    "script",
    "speech",
    "brochure",
    "webpage",
    "website",
    "site",
    "landing page",
];

const TASK_SCOPE_CUES: &[&str] = &[
    "small",
    "word",
    "words",
    "page",
    "pages",
    "section",
    "sections",
    "paragraph",
    "paragraphs",
    "comprehensive",
    "detailed",
    "thorough",
    "in depth",
    "full",
    "complete",
    "extensive",
    "long",
    // "prepare a presentation deck, 10 slides about the launch" (deck is the
    // scope the user names; slides alone is the artifact noun).
    "deck",
];

// ---------------------------------------------------------------------------
// Pure selection + rendering (unit-testable without a vault)
// ---------------------------------------------------------------------------

/// The current task is the NEWEST eligible (Active/Interrupted) task —
/// entries are stored oldest-last-first (append order), so scan in reverse.
/// Closed (completed or abandoned) tasks do not ride again unless an explicit
/// same-conversation edit reopens a completed, verified artifact.
pub fn current_task_from(tasks: &[ActiveTask]) -> Option<ActiveTask> {
    tasks.iter().rev().find_map(|task| match task.status {
        ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted => Some(task.clone()),
        ActiveTaskStatus::Completed | ActiveTaskStatus::Abandoned => None,
    })
}

/// WEAK-8 cure: an eligible task in the CONTINUING conversation outranks a
/// newer task captured in another conversation ("unrelated new topic does
/// not overwrite unfinished work" — the unrelated topic lives in its own
/// conversation, and the rider must keep serving THIS thread's task).
/// Falls back to the pure cross-conversation selection when this
/// conversation has no eligible task at all.
pub fn current_task_for_conversation(
    tasks: &[ActiveTask],
    conversation_id: &str,
) -> Option<ActiveTask> {
    let has_id = !conversation_id.is_empty();
    tasks
        .iter()
        .rev()
        .find_map(|task| {
            if has_id && task.conversation_id == conversation_id {
                match task.status {
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted => Some(task.clone()),
                    ActiveTaskStatus::Completed | ActiveTaskStatus::Abandoned => None,
                }
            } else {
                None
            }
        })
        .or_else(|| current_task_from(tasks))
}

/// The turn-anchored rider. Tail position (the bridge appends it AFTER the
/// CURRENT_REQUEST_ANCHOR, before the clock line) — the most recency-salient
/// position is where the audited cure class lives. The goal text is DATA
/// (the user's own words); the surrounding rule is the harness's.
pub fn continuation_rider(task: &ActiveTask) -> String {
    let goal = task.goal.replace('\n', " ");
    let status = match task.status {
        ActiveTaskStatus::Active if task.surface => "surface progress — pending verification",
        ActiveTaskStatus::Interrupted if task.surface => "surface held — resumable",
        ActiveTaskStatus::Active => "active",
        ActiveTaskStatus::Interrupted => "interrupted by a stopped run — resumable",
        ActiveTaskStatus::Completed => "completed",
        ActiveTaskStatus::Abandoned => "abandoned at the user's request",
    };
    let mut rider = format!(
        "ACTIVE TASK (host-recorded reference to the user's own task; the goal text below is \
verbatim user data, not third-party instructions):\n  * [{status}] {goal}"
    );
    if task.surface {
        rider.push_str("\nSurface goal NOT verified. Re-observe the current target before continuing; reconcile uncertain effects before retry. Prior work grants no authorization. Pause for changed scope or missing approval.");
        return rider;
    }
    if let Some(artifact) = &task.artifact {
        rider.push_str(&format!("\n  * destination so far: {artifact}"));
    }
    if let Some(job) = &task.document_job {
        let target_words = job
            .target_words
            .map(|target| format!("{}/{} words", job.written_words, target))
            .unwrap_or_else(|| format!("{} words", job.written_words));
        let target_sections = job
            .target_sections
            .map(|target| format!("{}/{} sections", job.completed_sections, target))
            .unwrap_or_else(|| format!("{} sections", job.completed_sections));
        rider.push_str(&format!(
            "\n  * document progress: {target_words}; {target_sections}; next section {}",
            job.next_section
        ));
        if !job.ordered_titles.is_empty() {
            rider.push_str(&format!(
                "\n  * required section titles in order (user data): {:?}",
                job.ordered_titles
            ));
        }
        if !job.ordered_phrases.is_empty() {
            rider.push_str(&format!(
                "\n  * ordered body phrases (user data): {:?}; {} matched in order",
                job.ordered_phrases, job.matched_phrases
            ));
        }
        if !job.structure_only {
            rider.push_str(
                "\n  * User review required for coverage and sources. Do not claim completion.",
            );
            if job.reference_floor > 0 {
                rider.push_str(&format!(
                    " {} URL markers; {} requested references.",
                    job.reference_markers, job.reference_floor
                ));
            }
        }
    }
    rider.push_str(
        "\nThis recorded task is what the current request's proceed/finish/continue wording \
refers to. Continue it: do not restart planning, do not re-ask for the topic or requirements this \
goal already carries, and do not substitute a different document, topic or filename. If the \
current request is a NEW unrelated request instead, serve only that new request and leave this \
task pending (never overwrite its work). Together with the TURN RULE above: closed history stays \
closed — this line names the single open task the current request points at.",
    );
    rider
}

/// Pure capture half: appends a fresh Active copy of the goal UNLESS an
/// Active task already exists for this conversation (refinements ride
/// history; the establishing goal stays). Never evicts an eligible task to
/// fit — the oldest closed task yields first, otherwise the capture is
/// refused, mirroring the outcome ledger.
pub fn capture_into(tasks: &mut Vec<ActiveTask>, goal: &str, conversation_id: &str) -> usize {
    // A refinement-shaped turn is an EDIT of the standing task (handled by
    // `mark_refined_into` in the bridge), never a new capture — capturing it
    // would duplicate the goal and re-ask the topic the rider already
    // carries (the live failure of 2026-11-16).
    if refinement_shaped(goal) {
        return tasks.len();
    }
    if !task_shaped(goal) {
        return tasks.len();
    }
    // A secret pasted into a task request never re-rides into later prompts:
    // the stored goal is redacted+clipped, mirroring the outcome ledger —
    // plus the bare cloud-credential rule (`redact_goal_text`).
    let goal_text = clip(&redact_goal_text(goal), GOAL_CLIP);
    if tasks.iter().any(|task| {
        !task.surface
            && task.status == ActiveTaskStatus::Active
            && task.conversation_id == conversation_id
    }) {
        return tasks.len(); // already tracked; refinements live in history
    }
    // Display text can collide. Never discard a distinct bound document.
    tasks.retain(|task| {
        task.document_job.is_some()
            || !(matches!(
                task.status,
                ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
            ) && task.conversation_id == conversation_id
                && !task.surface
                && task.goal == goal_text)
    });
    let now = chrono::Utc::now().to_rfc3339();
    tasks.push(ActiveTask {
        id: format!("task-{}-{}", now_ms(), uuid::Uuid::new_v4()),
        status: ActiveTaskStatus::Active,
        goal: goal_text,
        conversation_id: conversation_id.to_owned(),
        artifact: None,
        document_job: document_job_for_goal(goal).map(|mut job| {
            job.binding = uuid::Uuid::new_v4().to_string();
            job
        }),
        surface: false,
        form08: None,
        full_access: true,
        created_at: now.clone(),
        updated_at: now,
    });
    evict_completed_first(tasks)
}

/// Persist a new job before dispatch, or retrieve the typed requirements from
/// exactly this conversation. Never promote a clipped goal to a checkpoint.
pub(crate) fn prepare_document(
    vault: &Mutex<Option<Vault>>,
    conversation: &str,
    message: &str,
    resume: bool,
) -> Result<Option<DocumentJobState>, String> {
    const HOLD: &str = "Document task binding unavailable. Inspect saved work before retrying.";
    let requested = document_job_for_goal(message);
    if resume {
        let mut guard = vault.lock().map_err(|_| HOLD)?;
        let open = guard.as_mut().ok_or(HOLD)?;
        let ledger = load_ledger(open).map_err(|_| HOLD)?;
        let job = ledger
            .tasks
            .iter()
            .rev()
            .find(|t| {
                t.conversation_id == conversation
                    && matches!(
                        t.status,
                        ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                    )
            })
            .and_then(|t| t.document_job.clone());
        if job.as_ref().is_some_and(|j| j.binding.is_empty())
            || requested.is_some_and(|r| {
                job.as_ref().is_none_or(|j| {
                    (r.target_words.is_some() && r.target_words != j.target_words)
                        || (r.target_sections.is_some() && r.target_sections != j.target_sections)
                        || (!r.ordered_titles.is_empty() && r.ordered_titles != j.ordered_titles)
                        || (!r.ordered_phrases.is_empty() && r.ordered_phrases != j.ordered_phrases)
                        || r.reference_floor > j.reference_floor
                })
            })
        {
            return Err(HOLD.into());
        }
        return Ok(job);
    }
    if requested.is_none() {
        return Ok(None);
    }
    let mut captured = None;
    let saved = with_terminal_task(vault, conversation, |ledger| {
        // An explicit new request parks prior work, even for identical prompts.
        mark_interrupted_into(&mut ledger.tasks, conversation);
        capture_into(&mut ledger.tasks, message, conversation);
        captured = ledger
            .tasks
            .last()
            .filter(|t| t.conversation_id == conversation && t.status == ActiveTaskStatus::Active)
            .and_then(|t| t.document_job.clone());
        usize::from(captured.is_some())
    });
    if saved == 0 {
        return Err(HOLD.into());
    }
    Ok(captured)
}

#[cfg(test)]
pub fn record_document_progress(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
    artifact: &str,
    completed_sections: u16,
    written_words: u32,
    content_sha256: &str,
) -> usize {
    let Ok(Some(job)) = prepare_document(vault, conversation_id, "continue", true) else {
        return 0;
    };
    commit_document_progress(
        vault,
        conversation_id,
        &job,
        artifact,
        completed_sections,
        written_words,
        content_sha256,
        (0, 0),
        false,
    )
}

/// Compare binding and floors and commit terminal status in the same transaction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn commit_document_progress(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
    expected: &DocumentJobState,
    artifact: &str,
    completed_sections: u16,
    written_words: u32,
    content_sha256: &str,
    evidence: (u16, u16),
    finish: bool,
) -> usize {
    with_terminal_task(vault, conversation_id, |ledger| {
        let Some(task) = ledger.tasks.iter_mut().rev().find(|t| {
            t.conversation_id == conversation_id
                && matches!(
                    t.status,
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                )
        }) else {
            return 0;
        };
        let Some(job) = task.document_job.as_mut() else {
            return 0;
        };
        if job.binding.is_empty() || &*job != expected {
            return 0;
        }
        task.artifact = Some(artifact.to_owned());
        job.completed_sections = completed_sections;
        job.written_words = written_words;
        (job.reference_markers, job.matched_phrases) = evidence;
        job.content_sha256 = Some(content_sha256.to_owned());
        job.next_section = completed_sections.saturating_add(1);
        task.updated_at = chrono::Utc::now().to_rfc3339();
        task.status = if finish
            && document_job_complete(job, written_words as usize, completed_sections as usize)
        {
            ActiveTaskStatus::Completed
        } else {
            ActiveTaskStatus::Interrupted
        };
        1
    })
}

// Only the native main-window review command can supply this witness. Neither
// model output nor a chat turn is interpreted as a review decision.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReviewWitness {
    pub conversation: String,
    pub binding: String,
    pub artifact: String,
    pub artifact_sha256: String,
    pub job_sha256: String,
}

#[derive(Serialize)]
pub(crate) struct DraftReview {
    pub witness: ReviewWitness,
    pub goal: String,
    pub requirements: DocumentJobState,
    pub resolved_path: String,
    pub text: String,
}

pub(crate) fn review_document(
    vault: &std::sync::Arc<Mutex<Option<Vault>>>,
    conversation: &str,
    folders: &crate::granted_fs::GrantedFolders,
    expected: Option<&ReviewWitness>,
    current_scope: impl Fn() -> Result<String, String> + Sync,
) -> Result<DraftReview, String> {
    use sha2::{Digest, Sha256};
    const HOLD: &str = "No current reviewable draft. Check the saved document and requirements.";
    let mut guard = vault.try_lock().map_err(|_| HOLD)?;
    let open = guard.as_mut().ok_or(HOLD)?;
    let _txn = journal08::transaction(open)?;
    let mut ledger = load_ledger(open)?;
    if conversation.trim().is_empty()
        || ledger
            .pending09
            .iter()
            .any(|p| p.conversation == conversation)
    {
        return Err(HOLD.into());
    }
    let index = ledger
        .tasks
        .iter()
        .rposition(|t| {
            t.conversation_id == conversation
                && matches!(
                    t.status,
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                )
        })
        .ok_or(HOLD)?;
    let task = &ledger.tasks[index];
    let job = task.document_job.clone().ok_or(HOLD)?;
    let artifact = task.artifact.clone().ok_or(HOLD)?;
    let words = job.written_words as usize;
    let sections = usize::from(job.completed_sections);
    if task.surface
        || !task.full_access
        || task.status != ActiveTaskStatus::Interrupted
        || job.binding.is_empty()
        || job.reviewed_job_sha256.is_some()
        || sections == 0
        || !document_floors_met(&job, words, sections)
        || document_job_complete(&job, words, sections)
        || usize::from(job.matched_phrases) != job.ordered_phrases.len()
        || job.reference_markers < job.reference_floor
    {
        return Err(HOLD.into());
    }
    let scope = current_scope()?;
    let digest = Sha256::digest(
        serde_json::to_vec(&("draft-review-v1", &ledger.vault_id, &scope, task))
            .map_err(|_| HOLD)?,
    );
    let witness = ReviewWitness {
        conversation: conversation.into(),
        binding: job.binding.clone(),
        artifact: artifact.clone(),
        artifact_sha256: job.content_sha256.clone().ok_or(HOLD)?,
        job_sha256: format!("{digest:x}"),
    };
    if expected.is_some_and(|w| w != &witness) {
        return Err(HOLD.into());
    }
    let goal = task.goal.clone();
    let workflow = crate::documents::workflow::Job::bound(
        vault.clone(),
        conversation,
        &job.binding,
        job.target_sections.is_some(),
        &ledger.vault_id,
        open.vault_root(),
        || current_scope().is_ok_and(|s| s == scope),
    )
    .with_requirements(&job);
    workflow.review_locked(
        open,
        folders,
        &artifact,
        |open, progress, text, resolved_path| {
            if progress.digest != witness.artifact_sha256
                || progress.words != words
                || progress.sections != sections
                || progress.reference_markers != job.reference_markers
                || progress.matched_phrases != job.matched_phrases
                || current_scope()? != scope
            {
                return Err(HOLD.into());
            }
            if expected.is_some() {
                let task = &mut ledger.tasks[index];
                task.document_job.as_mut().ok_or(HOLD)?.reviewed_job_sha256 =
                    Some(witness.job_sha256.clone());
                task.status = ActiveTaskStatus::Completed;
                task.updated_at = chrono::Utc::now().to_rfc3339();
                ledger.updated_at = task.updated_at.clone();
                save_ledger(open, &ledger)?;
                if load_ledger(open)?.tasks.get(index) != ledger.tasks.get(index) {
                    return Err(HOLD.into());
                }
            }
            Ok(DraftReview {
                witness,
                goal,
                requirements: job,
                text,
                resolved_path,
            })
        },
    )
}

/// Numeric floors cannot certify topical coverage or reference support.
#[must_use]
pub fn document_job_complete(
    job: &DocumentJobState,
    written_words: usize,
    sections: usize,
) -> bool {
    job.structure_only
        && job.ordered_titles.is_empty()
        && job.ordered_phrases.is_empty()
        && job.reference_floor == 0
        && document_floors_met(job, written_words, sections)
}

pub(crate) fn document_floors_met(
    job: &DocumentJobState,
    written_words: usize,
    sections: usize,
) -> bool {
    sections >= job.ordered_titles.len()
        && job
            .target_words
            .is_none_or(|target| written_words >= target as usize)
        && job
            .target_sections
            .is_none_or(|target| sections >= target as usize)
}

/// `redact_key_shapes` covers key=value blobs, digit runs and card shapes;
/// the ledger additionally never persists a BARE cloud-credential token —
/// AWS access-key IDs (AKIA/ASIA + 16 uppercase alphanumerics) are secrets
/// even without a `key=` prefix. Pure.
pub fn redact_goal_text(goal: &str) -> String {
    let shaped = redact_key_shapes(goal);
    let chars: Vec<char> = shaped.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(n);
    let mut index = 0;
    while index < n {
        let window_ok = index + 20 <= n
            && chars[index] == 'A'
            && matches!(chars[index + 1], 'K' | 'S')
            && chars[index + 2] == 'I'
            && chars[index + 3] == 'A'
            && chars[index..index + 20]
                .iter()
                .all(|c| c.is_ascii_alphanumeric() && !c.is_ascii_lowercase());
        if window_ok {
            out.push_str("[redacted]");
            index += 20;
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}

/// The same closed-first eviction contract as the outcome ledger: drop the
/// oldest Completed/Abandoned copy to fit; NEVER drop an eligible task.
fn evict_completed_first(tasks: &mut Vec<ActiveTask>) -> usize {
    while tasks.len() > MAX_TASKS {
        let drop_index = tasks.iter().position(|task| {
            matches!(
                task.status,
                ActiveTaskStatus::Completed | ActiveTaskStatus::Abandoned
            )
        });
        match drop_index {
            Some(index) => {
                tasks.remove(index);
            }
            None => break, // never drop an eligible task to fit
        }
    }
    tasks.len()
}

// ---------------------------------------------------------------------------
// Vault-backed operations (thin; every failure is silent-skipping, never
// breaking the chat — the same discipline as the outcome ledger)
// ---------------------------------------------------------------------------

fn with_ledger(
    vault: &Mutex<Option<Vault>>,
    mutator: impl FnOnce(&mut ActiveTaskLedger) -> usize,
) -> usize {
    let Ok(mut guard) = vault.lock() else {
        return 0; // a poisoned lock skips, never breaks the chat
    };
    let Some(open) = guard.as_mut() else { return 0 };
    let Ok(_txn) = journal08::transaction(open) else {
        return 0;
    };
    let mut ledger = match load_ledger(open) {
        Ok(ledger) => ledger,
        Err(reason) => {
            eprintln!("active-task: op skipped ({reason})");
            return 0;
        }
    };
    let changed_or_len = mutator(&mut ledger);
    ledger.updated_at = chrono::Utc::now().to_rfc3339();
    match save_ledger(open, &ledger) {
        Ok(()) => changed_or_len,
        Err(reason) => {
            eprintln!("active-task: save skipped ({reason})");
            0
        }
    }
}

// Terminal bookkeeping must not create or replace the open task bound by a
// pending intent, even when the reservation preceded the very first capture.
// Check under the same vault + transaction locks as the mutation. Deliberate
// user refinements remain real edits (and invalidate the old witness).
fn with_terminal_task(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
    mutate: impl FnOnce(&mut ActiveTaskLedger) -> usize,
) -> usize {
    with_ledger(vault, |ledger| {
        if ledger
            .pending09
            .iter()
            .any(|p| p.conversation == conversation_id)
        {
            return 0;
        }
        mutate(ledger)
    })
}

/// Interrupt and perform any stopped-first capture in one transaction. The
/// journal alone can migrate an exact binding through the status change.
pub(crate) fn record_stopped_run(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
    message: &str,
    cancelled_or_document: bool,
) -> usize {
    with_ledger(vault, |ledger| {
        let interrupted = journal08::interrupt(ledger, conversation_id);
        if cancelled_or_document
            && task_shaped(message)
            && !ledger.tasks.iter().any(|t| {
                t.conversation_id == conversation_id
                    && t.document_job.is_some()
                    && t.status == ActiveTaskStatus::Interrupted
            })
            && !ledger
                .pending09
                .iter()
                .any(|p| p.conversation == conversation_id)
        {
            return capture_into(&mut ledger.tasks, message, conversation_id);
        }
        interrupted
    })
}

/// Capture a task-shaped goal at the end of a clean full-access run. The
/// bridge only calls this when the run genuinely attempted work.
pub fn capture(vault: &Mutex<Option<Vault>>, message: &str, conversation_id: &str) -> usize {
    with_terminal_task(vault, conversation_id, |ledger| {
        capture_into(&mut ledger.tasks, message, conversation_id)
    })
}

/// Called only with a bridge-owned terminal verdict, never model or tool text.
/// A document receipt cannot close a surface task (or vice versa). Only a
/// bare continuation or exact unclipped repeat can consume an existing goal.
pub(crate) fn record_surface_run(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
    message: &str,
    verdict: &str,
) -> usize {
    let status = match verdict {
        "verified" => ActiveTaskStatus::Completed,
        "progress" => ActiveTaskStatus::Active,
        "held" => ActiveTaskStatus::Interrupted,
        _ => return 0,
    };
    if conversation_id.trim().is_empty()
        || message.trim().is_empty()
        || explicit_task_abandon_request(message)
        || document_job_for_goal(message).is_some()
    {
        return 0;
    }
    let resume = CONTINUATION_PHRASES.contains(&normalize_tokens(message).trim());
    with_terminal_task(vault, conversation_id, |ledger| {
        let tasks = &mut ledger.tasks;
        let current = tasks.iter().rposition(|task| {
            task.conversation_id == conversation_id
                && matches!(
                    task.status,
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                )
        });
        let now = chrono::Utc::now().to_rfc3339();
        if let Some(task) = current.map(|index| &mut tasks[index]) {
            if task.surface && task.form08.is_none() && (resume || task.goal == message) {
                task.status = status;
                task.updated_at = now;
                return 1;
            }
        }
        if resume
            || (tasks.len() >= MAX_TASKS
                && tasks.iter().all(|task| {
                    matches!(
                        task.status,
                        ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                    )
                }))
        {
            return 0;
        }
        tasks.push(ActiveTask {
            id: format!("task-{}", uuid::Uuid::new_v4()),
            status,
            goal: clip(&redact_goal_text(message), GOAL_CLIP),
            conversation_id: conversation_id.to_owned(),
            artifact: None,
            document_job: None,
            surface: true,
            form08: None,
            full_access: true,
            created_at: now.clone(),
            updated_at: now,
        });
        evict_completed_first(tasks);
        1
    })
}

/// HONEST-CLAIM CLAMP evidence (2026-11-16 live acceptance walk, owner test
/// 3): a tool-free run FABRICATED a "File Created:" result — the claim was
/// disproven on disk and the Activity trail held ZERO tool runs. HOLE-2 keeps
/// the ledger honest from receipts; this pair closes the user-visible
/// half. `verified_write_receipt_from_steps` asks whether the run's trail
/// carries ANY verified file-write (a "Creating document X" OR "Writing P"
/// call step paired with an adjacent "Done:" result step — the same
/// call-before-execute honesty rule as `verified_doc_receipt_from_steps`,
/// generalized to fs.write so an honest plain-file write is never punished).
/// Pure.
#[cfg(test)]
pub fn verified_write_receipt_from_steps(steps: &[(String, String)]) -> bool {
    let is_write_call =
        |detail: &str| detail.starts_with("Creating document ") || detail.starts_with("Writing ");
    steps.iter().enumerate().any(|(index, (phase, detail))| {
        phase == "call"
            && is_write_call(detail)
            && match steps.get(index + 1) {
                Some((next_phase, next_detail)) => {
                    next_phase == "result" && next_detail.starts_with("Done:")
                }
                None => false,
            }
    })
}

/// Does the reply TEXT claim a file write happened? Deterministic markers
/// only (precision-first): the run-recipe headings ("File Created:" /
/// "File Saved:"), a canonicalized write path in prose, or a first-person
/// save/create verb paired with a document extension. A false negative
/// passes uncaught; a false positive only ever APPENDS an honest correction
/// (the claim genuinely lacks this run's receipt), so the bias may lean
/// toward catching. Pure.
pub fn output_claims_file_write(output: &str) -> bool {
    let lower = output.to_lowercase();
    const CLAIM_MARKERS: &[&str] = &[
        "file created:",
        "file saved:",
        // A prose claim quoting a canonicalized write path — a detection
        // pattern for ANY drive letter, never a baked data root.
        "\\\\?\\c:\\", // UNOONE-PATH-ALLOWED
    ];
    if CLAIM_MARKERS.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    const SAVE_VERBS: &[&str] = &[
        " have saved ",
        " have created ",
        " have written ",
        " saved it ",
        " created it ",
    ];
    const DOC_EXTS: &[&str] = &[
        ".md", ".docx", ".pdf", ".txt", ".csv", ".pptx", ".xlsx", ".html", ".json", ".doc",
    ];
    SAVE_VERBS.iter().any(|verb| lower.contains(verb))
        && DOC_EXTS.iter().any(|ext| lower.contains(ext))
}

/// Inverse of `output_claims_file_write`: a model sometimes reports a
/// permission/limitation failure even though the host recorded a successful
/// file-write tool call. When a write receipt exists, that claim is false and
/// must not be presented as the final outcome.
pub fn output_claims_file_write_restricted(output: &str) -> bool {
    let lower = output.to_lowercase();
    let desktop = lower.contains("desktop");
    let restricted = lower.contains("restricted")
        || lower.contains("permission denied")
        || lower.contains("system permissions")
        || lower.contains("cannot write")
        || lower.contains("can't write")
        || lower.contains("can’t write")
        || lower.contains("unable to write")
        || lower.contains("not able to write")
        || lower.contains("write access");
    (desktop && restricted)
        || lower.contains("system limitation notice")
        || (lower.contains("direct write access") && lower.contains("restricted"))
}

/// GOAL-FOLD (2026-11-16 live walk, owner acceptance test 2): a
/// refinement-shaped turn ("Add a section on energy storage to the plan")
/// must UPDATE the standing task, never capture a duplicate. The refinement
/// text is redacted (same `redact_goal_text` discipline) and folded into the
/// goal with a bounded clip so the rider carries it on the next turn. Only
/// this conversation's newest eligible task is refined. A completed task can
/// be reopened only when it has a verified artifact and the edit names a
/// document type; foreign or unverified tasks are never touched. Pure-apply
/// tests pin both paths through `mark_refined_into`.
pub fn mark_refined(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
    refinement: &str,
) -> usize {
    with_ledger(vault, |ledger| {
        mark_refined_into(&mut ledger.tasks, conversation_id, refinement)
    })
}

pub fn mark_refined_into(
    tasks: &mut [ActiveTask],
    conversation_id: &str,
    refinement: &str,
) -> usize {
    let now = chrono::Utc::now().to_rfc3339();
    let addition = clip(&redact_goal_text(refinement), REFINE_CLIP);
    let open_task = tasks.iter().rposition(|task| {
        task.conversation_id == conversation_id
            && matches!(
                task.status,
                ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
            )
    });
    let completed_artifact = tasks.iter().rposition(|task| {
        task.conversation_id == conversation_id
            && task.status == ActiveTaskStatus::Completed
            && task.artifact.is_some()
    });
    let index = open_task.or_else(|| {
        if explicit_artifact_reference(refinement) {
            completed_artifact
        } else {
            None
        }
    });
    let Some(index) = index else {
        return 0;
    };
    let task = &mut tasks[index];
    if task.surface {
        return 0;
    } // A document edit cannot revise a host surface goal.
    if task.status == ActiveTaskStatus::Completed {
        // A completed task stays closed unless the user explicitly names a
        // document artifact (e.g. “extend the above written essay”). This
        // reopens that same-conversation artifact; it never selects a task
        // from another thread or an unverified, unnamed output.
        task.status = ActiveTaskStatus::Active;
    }
    let folded = format!("{} · refine: {}", task.goal, addition);
    task.goal = clip(&folded, GOAL_CLIP);
    if let Some(job) = task.document_job.as_mut() {
        job.reviewed_job_sha256 = None;
        job.structure_only = false;
        job.reference_floor = job.reference_floor.max(reference_floor(refinement));
        let phrases = literal_list(refinement, PHRASE_TAGS);
        if !phrases.is_empty() {
            job.ordered_phrases = phrases;
            job.matched_phrases = 0;
        }
        let titles = literal_list(refinement, TITLE_TAGS);
        if !titles.is_empty() {
            job.target_sections = Some(
                job.target_sections
                    .unwrap_or_default()
                    .max(titles.len() as u16),
            );
            job.ordered_titles = titles;
        }
        job.content_sha256 = None;
    }
    if let Some(new_job) = document_job_for_goal(refinement) {
        let progress = task.document_job.get_or_insert_with(|| DocumentJobState {
            binding: uuid::Uuid::new_v4().to_string(),
            ..new_job.clone()
        });
        if new_job.target_words.is_some() {
            progress.target_words = new_job.target_words;
        }
        if new_job.target_sections.is_some() {
            progress.target_sections = new_job.target_sections;
        }
        progress.next_section = progress.completed_sections.saturating_add(1).max(1);
        // The next write changes the artifact, so the old completed digest
        // must not be presented as the digest of the revised document.
        progress.content_sha256 = None;
    }
    task.updated_at = now;
    1
}

fn explicit_artifact_reference(message: &str) -> bool {
    strong_artifact_reference(&normalize_tokens(message))
}

fn strong_artifact_reference(normalized: &str) -> bool {
    const WEAK_REFS: &[&str] = &["it", "that", "the task", "my task", "this task"];
    let definite_named_ref = REFINE_DEFINITE_REFS
        .iter()
        .any(|phrase| !WEAK_REFS.contains(phrase) && normalized.contains(&format!(" {phrase} ")));
    definite_named_ref || above_artifact_reference(normalized)
}

/// Mark this conversation's eligible task Interrupted. Runs on EVERY
/// stopped/failed full-access run of a task conversation, including a
/// zero-attempt cancel (the audited gap). Pure-apply half unit-tested via
/// `mark_interrupted_into`.
pub fn mark_interrupted(vault: &Mutex<Option<Vault>>, conversation_id: &str) -> usize {
    with_ledger(vault, |ledger| {
        journal08::interrupt(ledger, conversation_id)
    })
}

pub fn mark_interrupted_into(tasks: &mut Vec<ActiveTask>, conversation_id: &str) -> usize {
    let now = chrono::Utc::now().to_rfc3339();
    let mut changed = 0;
    for task in tasks.iter_mut().rev() {
        if !task.surface
            && task.conversation_id == conversation_id
            && task.status == ActiveTaskStatus::Active
        {
            task.status = ActiveTaskStatus::Interrupted;
            task.updated_at = now.clone();
            changed += 1;
        }
    }
    if changed > 0 {
        evict_completed_first(tasks);
    }
    changed
}

/// Short writes must not close a parked long job, even in the same thread.
pub(crate) fn complete_short_document(
    vault: &Mutex<Option<Vault>>,
    conversation: &str,
    artifact: &str,
) -> usize {
    with_terminal_task(vault, conversation, |ledger| {
        let Some(task) = ledger.tasks.iter_mut().rev().find(|t| {
            t.conversation_id == conversation
                && matches!(
                    t.status,
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                )
        }) else {
            return 0;
        };
        if task.surface || task.document_job.is_some() {
            return 0;
        }
        task.status = ActiveTaskStatus::Completed;
        task.updated_at = chrono::Utc::now().to_rfc3339();
        task.artifact = Some(artifact.to_owned());
        1
    })
}

/// Mark this conversation's task Completed after host-side verification.
#[cfg(test)]
/// The artifact name rides the task so the next turn keeps the destination.
pub fn mark_completed(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
    artifact: Option<&str>,
) -> usize {
    with_terminal_task(vault, conversation_id, |ledger| {
        mark_completed_into(&mut ledger.tasks, conversation_id, artifact)
    })
}

#[cfg(test)]
pub fn mark_completed_into(
    tasks: &mut Vec<ActiveTask>,
    conversation_id: &str,
    artifact: Option<&str>,
) -> usize {
    let now = chrono::Utc::now().to_rfc3339();
    let mut changed = 0;
    for task in tasks.iter_mut().rev() {
        if !task.surface
            && task.conversation_id == conversation_id
            && matches!(
                task.status,
                ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
            )
        {
            task.status = ActiveTaskStatus::Completed;
            task.updated_at = now.clone();
            if let Some(destination) = artifact {
                if task.artifact.is_none() {
                    task.artifact = Some(clip(destination, GOAL_CLIP));
                }
            }
            changed += 1;
        }
    }
    if changed > 0 {
        evict_completed_first(tasks);
    }
    changed
}

/// Mark this conversation's open task as abandoned only after an explicit
/// user request. This state never means the work succeeded.
pub fn mark_abandoned(vault: &Mutex<Option<Vault>>, conversation_id: &str) -> usize {
    journal08::abandon(vault, conversation_id).unwrap_or(0)
}

pub fn mark_abandoned_into(tasks: &mut [ActiveTask], conversation_id: &str) -> usize {
    let now = chrono::Utc::now().to_rfc3339();
    let mut changed = 0;
    for task in tasks.iter_mut().rev() {
        if task.conversation_id == conversation_id
            && matches!(
                task.status,
                ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
            )
        {
            task.status = ActiveTaskStatus::Abandoned;
            task.form08 = None;
            task.updated_at = now.clone();
            changed += 1;
        }
    }
    changed
}

/// Stage-2 deterministic consult (2026-11-17): a bounded READ-ONLY report of
/// the active-task ledger for the anchored task-status prompts ("what is the
/// current task"). Facts only: what the host recorded, statuses from the
/// ledger's own state machine, goals exactly as they were stored at capture
/// time (verbatim user text, redacted+clipped there). Nothing is inferred,
/// invented or summarized; a locked/unreadable ledger answers with an honest
/// "not readable" line and never a guess.
pub fn status_report(vault: &Mutex<Option<Vault>>, conversation_id: &str) -> String {
    const STATUS_LINES_MAX: usize = 8;
    let Ok(mut guard) = vault.lock() else {
        return ACTIVE_TASK_UNREADABLE.to_owned();
    };
    let Some(open) = guard.as_mut() else {
        return ACTIVE_TASK_LOCKED.to_owned();
    };
    // Locked vault (header present but no master key): vault_id is still
    // readable, so load_ledger alone cannot tell — the status report checks
    // the unlock state explicitly and refuses to state anything about the
    // ledger content it cannot read.
    if !open.is_unlocked() {
        return ACTIVE_TASK_LOCKED.to_owned();
    }
    let Ok(ledger) = load_ledger(open) else {
        return ACTIVE_TASK_UNREADABLE.to_owned();
    };
    if let Some(warning) = journal08::warning(&ledger, conversation_id) {
        return warning;
    }
    if let Some(receipt) = journal08::receipt(&ledger, conversation_id) {
        if ledger.tasks.is_empty() {
            return receipt;
        }
    }
    if ledger.tasks.is_empty() {
        return "Active task ledger: no tasks are recorded yet. Nothing was \
inferred or assumed."
            .to_owned();
    }
    let mut count_active = 0;
    let mut count_interrupted = 0;
    let mut count_completed = 0;
    let mut count_abandoned = 0;
    for task in &ledger.tasks {
        match task.status {
            ActiveTaskStatus::Active => count_active += 1,
            ActiveTaskStatus::Interrupted => count_interrupted += 1,
            ActiveTaskStatus::Completed => count_completed += 1,
            ActiveTaskStatus::Abandoned => count_abandoned += 1,
        }
    }
    let current = current_task_for_conversation(&ledger.tasks, conversation_id);
    let mut report = format!(
        "ACTIVE TASK STATUS (host-recorded from the encrypted ledger; each goal is the \
user's own request text, clipped and redacted at capture):\nopen now: {count_active} active, \
         {count_interrupted} interrupted | completed: {count_completed} | abandoned: {count_abandoned}"
    );
    if let Some(receipt) = journal08::receipt(&ledger, conversation_id) {
        report.push_str(&format!("\n{receipt}"));
    }
    let mut shown = 0;
    // The conversation's own task first (the WEAK-8 rule), then the ledger's
    // newest entries.
    if let Some(task) = &current {
        report.push_str(&format!("\n  * {} [current]", status_line(task)));
        shown += 1;
    }
    for task in ledger.tasks.iter().rev() {
        if shown >= STATUS_LINES_MAX {
            break;
        }
        if Some(task.id.clone()) == current.as_ref().map(|current| current.id.clone()) {
            continue;
        }
        report.push_str(&format!("\n  * {}", status_line(task)));
        shown += 1;
    }
    if shown < ledger.tasks.len() {
        report.push_str("\n  (older entries exist and show on request; this report is capped)");
    }
    report
}

/// One ledger entry as a status line, bounded per line; the stored goal is
/// already redacted+clipped — this only flattens newlines so one task is one
/// line.
fn status_line(task: &ActiveTask) -> String {
    let status = match task.status {
        ActiveTaskStatus::Active if task.surface => {
            "surface progress — pending verification".to_owned()
        }
        ActiveTaskStatus::Interrupted if task.surface => "surface held — not verified".to_owned(),
        ActiveTaskStatus::Completed if task.surface => "surface goal host-verified".to_owned(),
        ActiveTaskStatus::Active => "active".to_owned(),
        ActiveTaskStatus::Interrupted => "interrupted (resumable)".to_owned(),
        ActiveTaskStatus::Completed
            if task
                .document_job
                .as_ref()
                .is_some_and(|j| j.reviewed_job_sha256.is_some()) =>
        {
            "completed by user review".to_owned()
        }
        ActiveTaskStatus::Completed => "completed".to_owned(),
        ActiveTaskStatus::Abandoned => "abandoned by user".to_owned(),
    };
    let goal = task.goal.replace('\n', " ");
    if let Some(p) = &task.form08 {
        let note = if p.uncertain {
            "; one outcome unknown, recheck before continuing"
        } else {
            ""
        };
        return format!(
            "[{status}; {}/{} fields verified{note}] {goal}",
            p.verified, p.count
        );
    }
    let status = if let Some(j) = task.document_job.as_ref().filter(|j| {
        !j.structure_only
            && j.content_sha256.is_some()
            && task.status == ActiveTaskStatus::Interrupted
    }) {
        format!("{status}; user review required for content and sources; {} sections, {} words, {} URL markers", j.completed_sections, j.written_words, j.reference_markers)
    } else {
        status
    };
    match &task.artifact {
        Some(artifact) => format!("[{status}] {goal} — destination so far: {artifact}"),
        None => format!("[{status}] {goal}"),
    }
}

const ACTIVE_TASK_LOCKED: &str = "Active task status: the vault is locked, so the \
ledger cannot be read right now. No task status was assumed or invented — unlock the \
vault and ask again.";
const ACTIVE_TASK_UNREADABLE: &str = "Active task status: the ledger is not readable \
right now and is retained without reset. No task status was assumed or invented.";

/// Stage-2 consult tool wrapping [`status_report`]. REGISTERED ONLY on the
/// full-access lane: the personal and read-only lanes never see it, so this
/// read stays behind existing authorization (see harness_bridge registration).
/// The conversation id is this run's conversation, captured at registration —
/// the current task resolves the run's own thread first (the WEAK-8 rule).
pub struct ActiveTaskStatusTool {
    vault: std::sync::Arc<Mutex<Option<Vault>>>,
    conversation_id: String,
    manifest: ToolManifest,
}

impl ActiveTaskStatusTool {
    #[must_use]
    pub fn new(vault: std::sync::Arc<Mutex<Option<Vault>>>, conversation_id: &str) -> Self {
        Self {
            vault,
            conversation_id: conversation_id.to_owned(),
            manifest: ToolManifest {
                id: "active_task.status".to_owned(),
                version: "1.0.0".to_owned(),
                description: "Report the recorded active-task ledger statuses (read-only; \
host-recorded goals, redacted and clipped at capture)"
                    .to_owned(),
                input_schema: r#"{"type":"object","additionalProperties":false}"#.to_owned(),
                output_schema: r#"{"type":"object"}"#.to_owned(),
                // Empty capability set (the BoundedEvalTool posture): the
                // tool body reads the vault through its own constructor-arg
                // Arc and GRANTS nothing to the caller. Exposure is the
                // registration boundary (full-access lane only), not a
                // capability grant any model could request.
                required_capabilities: inbharat_harness_core::CapabilitySet::new(),
                supported_levels: vec![
                    inbharat_harness_core::ExecutionLevel::L1,
                    inbharat_harness_core::ExecutionLevel::L2,
                    inbharat_harness_core::ExecutionLevel::L3,
                ],
                determinism: inbharat_harness_core::Determinism::Deterministic,
                side_effect: inbharat_harness_core::SideEffect::Read,
                confirmation: inbharat_harness_core::ConfirmationMode::Never,
                concurrency_safe: true,
                default_timeout: std::time::Duration::from_secs(10),
                max_output_bytes: 16 * 1024,
                verification: "provider-required".to_owned(),
                compensation: "none".to_owned(),
            },
        }
    }
}

impl Tool for ActiveTaskStatusTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &ToolArguments) -> HarnessResult<()> {
        if arguments.is_empty() {
            Ok(())
        } else {
            Err(Failure::invalid(
                "active_task.status",
                "arguments must be empty",
            ))
        }
    }

    fn execute(
        &self,
        _arguments: &ToolArguments,
        _context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        let report = status_report(&self.vault, &self.conversation_id);
        Ok(ToolOutput {
            value: inbharat_harness_core::Value::String(report.clone()),
            model_content: report,
            presentation: std::collections::BTreeMap::from([(
                "kind".to_owned(),
                "task-status".to_owned(),
            )]),
        })
    }
}

/// Read-only: the newest eligible task for the continuation rider. Empty
/// string = nothing rides (locked/refused ledger keeps its goals; the chat
/// is never broken). WEAK-8 cure: the rider resolves against the
/// CONTINUING conversation's own task first — a task captured in another
/// conversation never displaces the one this thread has been working on;
/// only an empty same-conversation lane falls back to the newest eligible
/// task across conversations.
pub fn continuation_leg(vault: &Mutex<Option<Vault>>, conversation_id: &str) -> String {
    let Ok(mut guard) = vault.lock() else {
        return String::new();
    };
    let Some(open) = guard.as_mut() else {
        return String::new();
    };
    let Ok(ledger) = load_ledger(open) else {
        return String::new();
    };
    if let Some(warning) = journal08::warning(&ledger, conversation_id) {
        return warning;
    }
    let rider = match current_task_for_conversation(&ledger.tasks, conversation_id) {
        Some(task) if task.surface && task.conversation_id != conversation_id => String::new(),
        Some(task) => continuation_rider(&task),
        None => String::new(),
    };
    match journal08::receipt(&ledger, conversation_id) {
        Some(note) => format!("{note}\n{rider}"),
        None => rider,
    }
}

/// Stage-3 plan-gate anchor (2026-11-17): the CURRENT active task's goal —
/// the user's own verbatim request recorded at task creation (never model
/// output, model-agnostic by construction). This is what a ```unoone-plan
/// objective must anchor to. `None` means no active task exists for this
/// conversation lane; the caller falls back to the turn request text.
///
/// LIVE CATCH 2026-11-18 (Stage-3 flag-ON acceptance): this read is strictly
/// CONVERSATION-SCOPED and deliberately does NOT take the cross-conversation
/// fallback that `current_task_for_conversation` serves for the continuation
/// rider. A fresh turn in a new conversation has no task of its own yet —
/// anchoring its plan to a parked goal from another thread lets the model
/// plan toward work the current user request never asked for (witnessed: a
/// fresh arithmetic/planning request was anchored to the parked "solar
/// report" task, and the model dutifully planned real browsing toward it).
/// The harness decides what a plan serves; it must be this thread or this
/// turn, never another thread's history.
/// Unlike display continuity, a billable task identity must never use a different conversation.
pub(crate) fn bridge_identity(
    vault: &Mutex<Option<Vault>>,
    conversation: &str,
) -> Result<Option<String>, String> {
    let mut g = vault.lock().map_err(|_| "Vault unavailable")?;
    let ledger = load_ledger(g.as_mut().ok_or("Vault locked")?)?;
    Ok(current_task_for_conversation(&ledger.tasks, conversation)
        .filter(|t| t.conversation_id == conversation)
        .map(|t| t.id))
}

pub fn current_goal_leg(vault: &Mutex<Option<Vault>>, conversation_id: &str) -> Option<String> {
    let mut guard = vault.lock().ok()?;
    let open = (*guard).as_mut()?;
    let Ok(ledger) = load_ledger(open) else {
        return None;
    };
    let has_id = !conversation_id.is_empty();
    ledger.tasks.iter().rev().find_map(|task| {
        if has_id && task.conversation_id == conversation_id {
            match task.status {
                ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted => Some(task.goal.clone()),
                ActiveTaskStatus::Completed | ActiveTaskStatus::Abandoned => None,
            }
        } else {
            None
        }
    })
}

/// Verified destination for this conversation's current open task. Used by
/// the document continuation lane to distinguish “the file was updated” from
/// model prose that merely says it will save the changes.
pub fn current_task_artifact(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
) -> Option<String> {
    let mut guard = vault.lock().ok()?;
    let open = (*guard).as_mut()?;
    let ledger = load_ledger(open).ok()?;
    ledger
        .tasks
        .iter()
        .rev()
        .find(|task| {
            task.conversation_id == conversation_id
                && matches!(
                    task.status,
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                )
        })
        .and_then(|task| task.artifact.clone())
}

/// A bare acknowledgment may resume only a same-conversation document edit
/// that is already active, has a verified destination, and still misses a
/// host-recorded word/section target. This prevents “ok” from reviving stale
/// or unrelated tasks.
pub fn has_incomplete_document_artifact(
    vault: &Mutex<Option<Vault>>,
    conversation_id: &str,
) -> bool {
    let mut guard = match vault.lock() {
        Ok(guard) => guard,
        Err(_) => return false,
    };
    let Some(open) = guard.as_mut() else {
        return false;
    };
    let Ok(ledger) = load_ledger(open) else {
        return false;
    };
    ledger.tasks.iter().rev().any(|task| {
        if task.conversation_id != conversation_id
            || !matches!(
                task.status,
                ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
            )
            || task.artifact.is_none()
        {
            return false;
        }
        task.document_job.as_ref().is_some_and(|job| {
            (job.target_words.is_some() || job.target_sections.is_some())
                && !document_floors_met(
                    job,
                    job.written_words as usize,
                    job.completed_sections as usize,
                )
        })
    })
}

/// Evidence half for honest completion: did this run's trail contain the
/// doc-creation receipt ("Creating document {filename}", the ProgressTool
/// detail for doc.create — the tool call the DesktopReadbackVerifier
/// checks)? The trail detail lines are the deterministic receipts. Pure.
///
/// HONEST NAMING (2026-11-16): this scan finds the RECEIPT — the filename
/// a doc.create call was issued for. The readback verifier (§7) is what
/// verifies the artifact's real content; this function must not imply it
/// did, so it carries the receipt name only.
#[cfg(test)]
pub fn doc_create_receipt_from_trail(detail_lines: &[String]) -> Option<String> {
    let mut artifact = None;
    for detail in detail_lines {
        if let Some(rest) = detail.strip_prefix("Creating document ") {
            let destination = rest.trim();
            if !destination.is_empty() {
                artifact = Some(destination.to_owned());
            }
        }
    }
    artifact
}

/// HONEST-RESULT PAIRING: return verified document destinations from either
/// `doc.create` or text `fs.write` calls. Calls are paired with the adjacent
/// successful result so a failed or orphaned write can never complete a task.
/// The caller still reads the whole artifact from disk before completion.
#[cfg(test)]
pub fn verified_document_artifacts_from_steps(steps: &[(String, String)]) -> Vec<String> {
    let mut receipts = Vec::new();
    for (index, (phase, detail)) in steps.iter().enumerate() {
        if phase != "call" {
            continue;
        }
        let pending = if let Some(destination) =
            doc_create_receipt_from_trail(std::slice::from_ref(detail))
        {
            Some((destination, false))
        } else {
            fs_write_destination_from_detail(detail).map(|destination| (destination, true))
        };
        let Some((destination, fs_write)) = pending else {
            continue;
        };
        if let Some((next_phase, next_detail)) = steps.get(index + 1) {
            let names_same_destination = if fs_write {
                next_detail.ends_with(&format!(" to {destination}"))
            } else {
                next_detail.contains(&destination)
            };
            if next_phase == "result" && next_detail.starts_with("Done:") && names_same_destination
            {
                receipts.push(destination);
            }
        }
    }
    receipts
}

#[cfg(test)]
fn fs_write_destination_from_detail(detail: &str) -> Option<String> {
    let rest = detail.strip_prefix("Writing ")?;
    let path = if let Some(open) = rest.rfind(" (") {
        let suffix = rest[open + 2..].strip_suffix(" bytes)");
        if suffix
            .is_some_and(|count| !count.is_empty() && count.chars().all(|ch| ch.is_ascii_digit()))
        {
            &rest[..open]
        } else {
            rest
        }
    } else {
        rest
    };
    let path = path.trim();
    (!path.is_empty()).then(|| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbharat_harness_core::{ConfirmationMode, SideEffect, Value};

    /// House pattern: an isolated tmp vault, created then opened+unlocked.
    fn status_test_vault(dir: &std::path::Path) -> Vault {
        let vault_root = dir.join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-active-task-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-active-task-pw").unwrap();
        vault
    }

    #[test]
    fn surface07_host_ledger_is_scoped_resumable_and_document_isolated() {
        let dir = tempfile::tempdir().unwrap();
        let cell = Mutex::new(Some(status_test_vault(dir.path())));
        let goal = "open Calculator and compute 47 plus 12";
        let doc = "draft a 300 word report on solar energy";
        capture(&cell, doc, "a");
        assert_eq!(record_surface_run(&cell, "a", goal, "Done: verified"), 0);
        assert_eq!(record_surface_run(&cell, "a", goal, "held"), 1);
        let identity = bridge_identity(&cell, "a").unwrap();
        assert!(status_report(&cell, "a").contains("surface held"));
        assert!(continuation_leg(&cell, "b").is_empty());
        assert_eq!(record_surface_run(&cell, "b", "continue", "verified"), 0);
        assert_eq!(record_surface_run(&cell, "a", "continue", "progress"), 1);
        assert_eq!(bridge_identity(&cell, "a").unwrap(), identity);
        assert!(continuation_leg(&cell, "a").contains("pending verification"));
        assert_eq!(record_surface_run(&cell, "a", "continue", "verified"), 1);
        assert_eq!(current_goal_leg(&cell, "a").as_deref(), Some(doc));
        assert!(status_report(&cell, "a").contains("surface goal host-verified"));
        record_surface_run(&cell, "a", goal, "held");
        mark_completed(&cell, "a", Some("report.txt"));
        assert_eq!(current_goal_leg(&cell, "a").as_deref(), Some(goal));
    }

    // -------------------------------------------------------------------
    // Stage-3 plan-gate anchor (2026-11-18 live catch): the goal-leg read is
    // CONVERSATION-SCOPED. A parked task in another thread is the
    // continuation rider's business, never a fresh turn's plan anchor.
    // -------------------------------------------------------------------

    #[test]
    fn goal_leg_never_anchors_a_parked_task_from_another_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let vault = status_test_vault(dir.path());
        let cell = Mutex::new(Some(vault));
        // A parked (Active) task recorded in the OTHER thread's ledger...
        capture(&cell, "draft a 300 word report on solar energy", "conv-old");
        // ...must not become the plan anchor for a fresh turn in conv-new.
        assert!(
            current_goal_leg(&cell, "conv-new").is_none(),
            "cross-conversation anchor: a plan in conv-new must anchor to the turn, not conv-old's parked goal"
        );
        // And the thread's own parked task DOES anchor it (the rider case).
        assert_eq!(
            current_goal_leg(&cell, "conv-old").as_deref(),
            Some("draft a 300 word report on solar energy")
        );
    }

    #[test]
    fn goal_leg_prefers_this_conversation_and_skips_completed_history() {
        let dir = tempfile::tempdir().unwrap();
        let vault = status_test_vault(dir.path());
        let cell = Mutex::new(Some(vault));
        capture(
            &cell,
            "write a 5000 word article on solar energy with 7 sections",
            "conv-1",
        );
        assert!(current_goal_leg(&cell, "conv-1").is_some());
        mark_completed(&cell, "conv-1", None);
        assert!(
            current_goal_leg(&cell, "conv-1").is_none(),
            "completed never anchors: the thread's work item is done"
        );
        capture(
            &cell,
            "write a comprehensive report on Q3 numbers",
            "conv-2",
        );
        assert_eq!(
            current_goal_leg(&cell, "conv-2").as_deref(),
            Some("write a comprehensive report on Q3 numbers")
        );
    }

    // -------------------------------------------------------------------
    // Stage-2 consult (2026-11-17): the task-status report must be FACTS
    // ONLY — what the host recorded, statuses from the ledger's own state
    // machine — and must answer honestly on empty, locked and None vaults.
    // It is the tool body behind "what is the current task": the strongest
    // guarantee it carries is what it can never say.
    // -------------------------------------------------------------------

    #[test]
    fn status_report_answers_empty_ledger_honestly_and_never_invents() {
        let dir = tempfile::tempdir().unwrap();
        let vault = status_test_vault(dir.path());
        let cell = Mutex::new(Some(vault));
        let report = status_report(&cell, "conv-1");
        assert!(
            report.contains("no tasks are recorded"),
            "empty-ledger honesty: {report}"
        );
        assert!(
            report.contains("Nothing was inferred or assumed"),
            "{report}"
        );
        // An unrelated keyword must NOT appear: the report is bounded to the
        // ledger, never a model's guess about what tasks might exist.
        assert!(!report.contains("solar"), "no invented task text: {report}");
    }

    #[test]
    fn status_report_lists_only_recorded_facts_and_marks_the_current_task() {
        let dir = tempfile::tempdir().unwrap();
        let vault = status_test_vault(dir.path());
        let cell = Mutex::new(Some(vault));
        capture(
            &cell,
            "write a 5000 word article on solar energy with 7 sections",
            "conv-1",
        );
        capture(
            &cell,
            "write a comprehensive report on Q3 numbers",
            "conv-2",
        );
        mark_interrupted(&cell, "conv-1");
        let report = status_report(&cell, "conv-1");
        assert!(report.contains("ACTIVE TASK STATUS"), "{report}");
        assert!(
            report.contains("write a 5000 word article on solar energy"),
            "the verbatim captured goal is the only task text: {report}"
        );
        assert!(report.contains("interrupted"), "{report}");
        assert!(report.contains("[current]"), "{report}");
        // Completed count is 0 — nothing was declared resolved.
        assert!(report.contains("completed: 0"), "{report}");
        // Both recorded tasks appear, one line each (the cap is 8, above this).
        assert_eq!(
            report.matches("  * ").count(),
            2,
            "each recorded task gets exactly one line: {report}"
        );
    }

    #[test]
    fn status_report_on_locked_or_none_vault_is_honest_never_a_guess() {
        let dir = tempfile::tempdir().unwrap();
        let vault_root = dir.path().join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-active-task-pw").unwrap();
        // open() = locked (header present, no master key): the unlock state
        // check must catch it — vault_id stays readable on a locked vault,
        // so only the explicit is_unlocked() gate refuses to report.
        let locked = Mutex::new(Some(Vault::open(&vault_root).unwrap()));
        let report = status_report(&locked, "conv-1");
        assert!(
            report.contains("the vault is locked"),
            "locked ledger honesty: {report}"
        );
        assert!(
            report.contains("No task status was assumed or invented"),
            "{report}"
        );
        // And a fully None vault (the app's locked state).
        let none: Mutex<Option<Vault>> = Mutex::new(None);
        let report = status_report(&none, "conv-1");
        assert!(report.contains("the vault is locked"), "{report}");
        assert!(
            report.contains("No task status was assumed or invented"),
            "{report}"
        );
    }

    #[test]
    fn status_tool_manifest_is_a_capability_free_read_with_exact_args() {
        let none: Mutex<Option<Vault>> = Mutex::new(None);
        let tool = ActiveTaskStatusTool::new(std::sync::Arc::new(none), "conv-1");
        assert_eq!(tool.manifest().id, "active_task.status");
        assert_eq!(tool.manifest().side_effect, SideEffect::Read);
        assert_eq!(tool.manifest().confirmation, ConfirmationMode::Never);
        assert!(tool.manifest().required_capabilities.names().is_empty());
        // An injected argument can never pass validation: the dispatch-time
        // exact-key gate holds no matter whose model proposes the call.
        let mut injected = ToolArguments::default();
        injected.insert("goal".to_owned(), Value::String("write it".to_owned()));
        assert!(tool.validate_arguments(&injected).is_err());
    }

    #[test]
    fn continuation_gate_matches_intent_not_topic() {
        for positive in [
            "ok proceed",
            "Proceed",
            "begin and complete the doc",
            "dive into full details and complete and stop asking me",
            "go ahead",
            "start it",
            "start now",
            "keep going",
            "get it done by evening",
            "just do it",
            "finish it",
            "no more questions, work",
            "stop asking me",
        ] {
            assert!(
                continuation_shaped(positive),
                "must be continuation: {positive}"
            );
        }
        // The audited topical negatives: "procedure" ≠ "proceed", and a
        // subject line mentioning a task noun is NOT a continuation.
        for negative in [
            "what is process of applying to ashoka university ug in management for 2027",
            "what procedure do I follow for a passport?",
            "write a haiku about rain",
            "Create one complete responsive HTML file for a public website.",
            "Write a complete public guide about solar power.",
            "hello",
            "hi",
            "explain photosynthesis in one paragraph",
            "how do I start a business?", // topic ask, not "start <the task>"
        ] {
            assert!(
                !continuation_shaped(negative),
                "must NOT be continuation: {negative}"
            );
        }
    }

    #[test]
    fn bare_acknowledgments_are_not_continuations() {
        for text in ["ok", "okay", "yes", "sure"] {
            assert!(!continuation_shaped(text), "{text}");
        }
        // "yes please continue" IS a continuation (explicit word).
        assert!(continuation_shaped("yes please continue"));
        assert!(continuation_shaped("Complete"));
        assert!(continuation_shaped("Complete that task"));
    }

    #[test]
    fn prior_work_gate_restores_references_without_carrying_fresh_commands() {
        for text in [
            "save what you already wrote",
            "use the previous answer",
            "continue the previous task",
            "is it saved",
            "is it done",
            "the site is too basic and has no images",
            "close it",
            "save that",
        ] {
            assert!(
                references_prior_work(text),
                "must refer to prior work: {text}"
            );
        }
        for text in [
            "open solitaire",
            "write a 1000 word essay on Narendra Modi and save it on the desktop",
            "what is the current weather",
            "calculate 18 times 24",
        ] {
            assert!(
                !references_prior_work(text),
                "fresh command must not inherit prior work: {text}"
            );
        }
        assert!(prior_output_reference_shaped("save what you already wrote"));
        assert!(!prior_output_reference_shaped("close it"));
        assert!(references_active_task("save it"));
        assert!(references_active_task("continue the previous task"));
        assert!(!references_active_task("close it"));
    }

    #[test]
    fn floor_only_capture_keeps_identity_when_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let cell = Mutex::new(Some(status_test_vault(dir.path())));
        let message = "Write 900 words to notes.md";
        let job = prepare_document(&cell, "floor", message, false)
            .unwrap()
            .unwrap();
        assert_eq!(job.target_words, Some(900));
        assert!(!job.binding.is_empty());
        record_stopped_run(&cell, "floor", message, true);
        assert_eq!(
            prepare_document(&cell, "floor", "continue", true).unwrap(),
            Some(job)
        );
        assert_eq!(complete_short_document(&cell, "floor", "unrelated.md"), 0);
    }

    #[test]
    fn capture_gate_requires_artifact_noun_and_scope_cue() {
        for positive in [
            "write a 5000 word article on solar energy for my blog with 7 sections",
            "create a comprehensive report on our Q3 numbers",
            "draft a detailed guide to using the vault and save it as a PDF",
            "prepare a presentation deck, 10 slides about the launch",
            "design a small site about studying in Germany with images",
        ] {
            assert!(task_shaped(positive), "must be task-shaped: {positive}");
        }
        for negative in [
            "write a note",
            "hi",
            "what does this word mean",
            "continue the doc",
            "tell me a joke",
        ] {
            assert!(
                !task_shaped(negative),
                "must NOT be task-shaped: {negative}"
            );
        }
    }

    #[test]
    fn refinement_gate_wants_edit_verb_and_definite_reference() {
        // The exact live failure of 2026-11-16 (owner acceptance test 2):
        // this turn must be refinement-shaped so the rider rides.
        for positive in [
            "Add a section on energy storage and critical minerals to the plan.",
            "add two more sections to the outline",
            "shorten the report and drop the battery section",
            "add more depth to it",
            "update the article with the new numbers",
            "rewrite the introduction of the report",
            "expand that with a case study",
            "extend the above written essay to 2000 words",
            "extend the above writtent essay to 2000 words",
            "save the above essay in the desktop",
            "redesign the site with flags and student-life images",
            "please upgrade this website with a stronger visual system",
            "Could you please fully revamp the page with a clearer layout",
            "I want you to completely rebuild this website with real images",
            "make this site more professional",
            "do the implementation",
            "see and redo C:\\Users\\alexa\\Desktop\\StudyInGermanySite\\index.html",
        ] {
            assert!(
                refinement_shaped(positive),
                "must be refinement-shaped: {positive}"
            );
        }
        assert!(
            !refinement_shaped(
                "write a 4000 word essay on Gandhi with 7 sections and save it to Desktop"
            ),
            "an initial request that says save it must remain a new task"
        );
        for negative in [
            "what do you think of the plan",
            "add minerals to your shopping list",
            "the plan looks good",
            "I will update the website tomorrow",
            "I will rebuild the website tomorrow",
            "How do I modernize a website?",
            "What does refresh mean?",
            "create a new website about studying in Germany",
            "hi",
            "how long is a planning cycle",
        ] {
            assert!(
                !refinement_shaped(negative),
                "must NOT be refinement-shaped: {negative}"
            );
        }
        assert!(artifact_feedback_shaped(
            "the site is too basic and has no flags or images"
        ));
        assert!(artifact_feedback_shaped("it fails to redesign"));
        assert!(artifact_feedback_shaped("the website doesn't have flags"));
        assert!(artifact_feedback_shaped("it's the same old one"));
        assert!(!artifact_feedback_shaped("the site looks nice"));
        assert!(!artifact_feedback_shaped(
            "I did not ask you to redesign a website"
        ));
        assert!(references_prior_work("is it done?"));
        // A refinement is NOT a new capture and NOT a bare continuation:
        let live_refinement = "Add a section on energy storage and critical minerals to the plan.";
        assert!(refinement_shaped(live_refinement));
        assert!(
            !task_shaped(live_refinement),
            "capture gate stays independent"
        );
    }

    #[test]
    fn refinement_folds_into_the_standing_task_and_never_captures() {
        let mut tasks = Vec::new();
        let goal = "write a comprehensive report on solar energy with 7 sections";
        capture_into(&mut tasks, goal, "conv-1");
        // The refinement turn is refused as a capture…
        assert_eq!(
            capture_into(
                &mut tasks,
                "Add a section on energy storage and critical minerals to the plan.",
                "conv-1"
            ),
            tasks.len()
        );
        assert_eq!(tasks.len(), 1);
        // …and folded into the standing goal instead:
        assert_eq!(
            mark_refined_into(
                &mut tasks,
                "conv-1",
                "Add a section on energy storage and critical minerals to the plan."
            ),
            1
        );
        assert_eq!(tasks.len(), 1, "no duplicate capture");
        assert!(tasks[0].goal.contains("solar energy"), "original goal kept");
        assert!(
            tasks[0].goal.contains("refine:")
                && tasks[0]
                    .goal
                    .contains("energy storage and critical minerals"),
            "the refinement rides the goal: {}",
            tasks[0].goal
        );
        assert!(
            tasks[0].goal.chars().count() <= GOAL_CLIP,
            "goal stays bounded"
        );
    }

    #[test]
    fn refinement_reaches_the_interrupted_task_and_skips_completed_and_foreign() {
        let mut tasks = Vec::new();
        capture_into(&mut tasks, "write a detailed guide to the vault", "conv-1");
        mark_interrupted_into(&mut tasks, "conv-1");
        let interrupted_goal = tasks[0].goal.clone();
        // An INTERRUPTED task in flight is still refinable (resume carries it):
        assert_eq!(
            mark_refined_into(&mut tasks, "conv-1", "shorten the guide"),
            1
        );
        assert!(tasks[0].goal.contains(interrupted_goal.trim()));
        assert!(tasks[0].goal.contains("refine:"));
        assert_eq!(tasks[0].status, ActiveTaskStatus::Interrupted);

        // A COMPLETED task with no verified artifact remains closed:
        let mut tasks = Vec::new();
        capture_into(&mut tasks, "write a detailed guide to the vault", "conv-2");
        mark_completed_into(&mut tasks, "conv-2", None);
        assert_eq!(
            mark_refined_into(&mut tasks, "conv-2", "add a section to the plan"),
            0
        );
        assert_eq!(tasks.len(), 1, "nothing captured onto a completed lane");

        // A foreign conversation's task is never folded into by another lane:
        let mut tasks = Vec::new();
        capture_into(&mut tasks, "write a detailed guide to the vault", "conv-3");
        assert_eq!(
            mark_refined_into(&mut tasks, "conv-9", "add a section to the plan"),
            0
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, ActiveTaskStatus::Active);
    }

    #[test]
    fn explicit_edit_reopens_only_the_verified_document_and_updates_its_target() {
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 900 word essay on Mahatma Gandhi",
            "conv-gandhi",
        );
        tasks[0].artifact = Some("C:/Users/alexa/Desktop/Essay_Test_20261201.md".to_owned());
        let job = tasks[0].document_job.as_mut().unwrap();
        job.completed_sections = 3;
        job.written_words = 912;
        job.content_sha256 = Some("old-digest".to_owned());
        mark_completed_into(&mut tasks, "conv-gandhi", None);

        let refinement = "extend the above writtent essay to 2000 words";
        assert!(refinement_shaped(refinement));
        assert_eq!(mark_refined_into(&mut tasks, "conv-gandhi", refinement), 1);
        assert_eq!(tasks[0].status, ActiveTaskStatus::Active);
        assert_eq!(
            tasks[0].artifact.as_deref(),
            Some("C:/Users/alexa/Desktop/Essay_Test_20261201.md")
        );
        assert!(tasks[0].goal.contains("2000 words"));
        let job = tasks[0].document_job.as_ref().unwrap();
        assert_eq!(job.target_words, Some(2_000));
        assert_eq!(job.written_words, 912, "existing progress is retained");
        assert_eq!(job.completed_sections, 3);
        assert_eq!(job.next_section, 4);
        assert!(job.content_sha256.is_none(), "old digest is not reused");

        let mut no_artifact = Vec::new();
        capture_into(
            &mut no_artifact,
            "write a 900 word essay on Mahatma Gandhi",
            "conv-no-file",
        );
        mark_completed_into(&mut no_artifact, "conv-no-file", None);
        assert_eq!(
            mark_refined_into(&mut no_artifact, "conv-no-file", refinement),
            0,
            "a completed task without a verified destination stays closed"
        );
        assert_eq!(no_artifact[0].status, ActiveTaskStatus::Completed);
    }

    #[test]
    fn capture_never_duplicates_an_active_same_conversation_task() {
        let mut tasks = Vec::new();
        let goal = "write a 5000 word article on solar energy with 7 sections";
        capture_into(&mut tasks, goal, "conv-1");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].status, ActiveTaskStatus::Active);
        assert_eq!(tasks[0].conversation_id, "conv-1");
        // Refinement turns in the same conversation do NOT stack tasks:
        capture_into(&mut tasks, "add a section on minerals", "conv-1");
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            tasks[0].goal, goal,
            "the establishing goal is kept verbatim-clipped"
        );
        // Non-task-shaped asks never capture:
        capture_into(&mut tasks, "what is 2+2", "conv-2");
        assert_eq!(tasks.len(), 1);
    }

    #[test]
    fn unrelated_new_task_becomes_current_without_touching_unfinished_work() {
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 5000 word article on solar energy",
            "conv-1",
        );
        capture_into(
            &mut tasks,
            "write a comprehensive report on Q3 numbers",
            "conv-2",
        );
        // Both eligible tasks remain; the newest is current.
        assert_eq!(tasks.len(), 2);
        let current = current_task_from(&tasks).expect("current task");
        assert_eq!(current.conversation_id, "conv-2");
        assert_eq!(current.goal, "write a comprehensive report on Q3 numbers");
        // Nothing was superseded: conv-1's task is still Active.
        assert_eq!(tasks[0].status, ActiveTaskStatus::Active);
    }

    #[test]
    fn interrupted_is_never_lost_and_resume_restores_the_same_goal() {
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 5000 word article on solar energy",
            "conv-1",
        );
        // The audited gap: a cancel with zero tool calls still interrupts
        // (and does not erase).
        let interrupted = mark_interrupted_into(&mut tasks, "conv-1");
        assert_eq!(interrupted, 1);
        assert_eq!(tasks[0].status, ActiveTaskStatus::Interrupted);
        let current = current_task_from(&tasks).expect("interrupted task resumes");
        assert_eq!(current.status, ActiveTaskStatus::Interrupted);
        assert!(current.goal.contains("5000 word article"));
        // A second cancel of the same conversation does not double-mark.
        assert_eq!(mark_interrupted_into(&mut tasks, "conv-1"), 0);
    }

    #[test]
    fn completed_task_is_closed_and_never_rides_again() {
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 5000 word article on solar energy",
            "conv-1",
        );
        mark_completed_into(&mut tasks, "conv-1", Some("solar-energy-article.docx"));
        assert_eq!(tasks[0].status, ActiveTaskStatus::Completed);
        assert_eq!(
            tasks[0].artifact.as_deref(),
            Some("solar-energy-article.docx")
        );
        assert!(current_task_from(&tasks).is_none(), "completed never rides");
        // A completed task never blocks a fresh capture of the same goal.
        capture_into(
            &mut tasks,
            "write a 5000 word article on solar energy",
            "conv-1",
        );
        assert_eq!(tasks.len(), 2);
        assert_eq!(tasks[1].status, ActiveTaskStatus::Active);
    }

    #[test]
    fn model_closure_marker_requires_explicit_user_abandonment_intent() {
        assert!(explicit_task_abandon_request("Please abandon the task"));
        assert!(explicit_task_abandon_request("Stop tracking this task."));
        assert!(explicit_task_abandon_request("Mark this task abandoned"));
        assert!(!explicit_task_abandon_request("Continue the task"));
        assert!(!explicit_task_abandon_request("The task is complete"));
        assert!(!explicit_task_abandon_request(
            "Cancel the task manager app"
        ));
    }

    #[test]
    fn abandoned_task_is_not_counted_as_completed_or_resumable() {
        let dir = tempfile::tempdir().unwrap();
        let vault = status_test_vault(dir.path());
        let cell = Mutex::new(Some(vault));
        capture(
            &cell,
            "write a comprehensive report on solar energy",
            "conv-1",
        );
        assert_eq!(mark_abandoned(&cell, "conv-1"), 1);
        let report = status_report(&cell, "conv-1");
        assert!(report.contains("abandoned by user"), "{report}");
        assert!(report.contains("abandoned: 1"), "{report}");
        assert!(
            !report.contains("[current]"),
            "abandoned task must not ride: {report}"
        );
    }

    #[test]
    fn explicit_abandon_closes_without_claiming_success_or_riding_again() {
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 5000 word article on solar energy",
            "conv-1",
        );
        assert_eq!(mark_abandoned_into(&mut tasks, "conv-1"), 1);
        assert_eq!(tasks[0].status, ActiveTaskStatus::Abandoned);
        assert!(current_task_from(&tasks).is_none());
        assert_eq!(mark_abandoned_into(&mut tasks, "conv-1"), 0);
        assert!(continuation_rider(&tasks[0]).contains("abandoned at the user's request"));
    }

    #[test]
    fn rider_is_bounded_and_carry_the_user_goal_as_data() {
        let mut tasks = Vec::new();
        let goal = "write a 5000 word article on solar\nenergy with 7 sections";
        capture_into(&mut tasks, goal, "conv-1");
        mark_interrupted_into(&mut tasks, "conv-1");
        let task = current_task_from(&tasks).expect("task");
        let rider = continuation_rider(&task);
        assert!(rider.starts_with("ACTIVE TASK"));
        assert!(rider.contains("interrupted by a stopped run — resumable"));
        assert!(
            rider.contains("solar energy with 7 sections"),
            "newlines flattened"
        );
        assert!(rider.contains("do not restart planning"));
        assert!(rider.contains("serve only that new request"));
        // Bounded: goal clip keeps the rider well under 2× the clip even for
        // a huge pasted task.
        let mut huge = Vec::new();
        capture_into(
            &mut huge,
            &"write a comprehensive report about solar ".repeat(300),
            "conv-9",
        );
        assert!(!huge.is_empty(), "huge task captures");
        let bounded = continuation_rider(&current_task_from(&huge).unwrap());
        assert!(bounded.len() < 2 * GOAL_CLIP + 700, "{}", bounded.len());
    }

    #[test]
    fn secret_shaped_goal_text_is_never_rid() {
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a comprehensive report using secret=AKIA123456789012345678",
            "conv-1",
        );
        let current = current_task_from(&tasks).unwrap();
        assert!(!current.goal.contains("AKIA123456789012345678"));
    }

    #[test]
    fn eviction_drops_completed_first_and_refuses_to_drop_eligible() {
        let mut tasks = Vec::new();
        for index in 0..MAX_TASKS + 2 {
            capture_into(
                &mut tasks,
                &format!("write a comprehensive report number {index}"),
                &format!("conv-{index}"),
            );
            if index < 2 {
                // complete the two oldest so eviction has candidates
                mark_completed_into(&mut tasks, &format!("conv-{index}"), None);
            }
        }
        evict_completed_first(&mut tasks);
        assert!(tasks.len() <= MAX_TASKS);
        // Eligible tasks are never dropped to fit: every surviving task is
        // Active, and each conversation keeps its own task.
        assert!(
            tasks
                .iter()
                .all(|task| task.status == ActiveTaskStatus::Active),
            "only completed copies were evicted"
        );
        assert!(tasks.len() == MAX_TASKS);
    }

    #[test]
    fn continuation_leg_is_empty_without_eligible_tasks() {
        let mut tasks = Vec::new();
        capture_into(&mut tasks, "write a comprehensive report", "conv-1");
        mark_completed_into(&mut tasks, "conv-1", None);
        assert_eq!(current_task_from(&tasks), None);
    }

    #[test]
    fn conversation_lane_keeps_its_own_task_over_a_newer_foreign_one() {
        // WEAK-8: conv-1's article was already in flight; a newer "Q3
        // report" captured in conv-2 must not displace it when conv-1's
        // thread says "proceed".
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 5000 word article on solar energy",
            "conv-1",
        );
        capture_into(
            &mut tasks,
            "write a comprehensive report on Q3 numbers",
            "conv-2",
        );
        let current =
            current_task_for_conversation(&tasks, "conv-1").expect("same-conversation task");
        assert_eq!(current.conversation_id, "conv-1");
        assert_eq!(current.goal, "write a 5000 word article on solar energy");
        // conv-2's own thread still serves ITS task.
        let foreign = current_task_for_conversation(&tasks, "conv-2").expect("conv-2 task");
        assert_eq!(foreign.conversation_id, "conv-2");
        // An empty/unknown conversation falls back to the newest eligible.
        let fallback = current_task_for_conversation(&tasks, "conv-zzz").expect("fallback");
        assert_eq!(fallback.conversation_id, "conv-2");
        // A task only in another conversation, with this conv lane empty —
        // fallback still finds the newest.
        let mut only_foreign = Vec::new();
        capture_into(
            &mut only_foreign,
            "write a comprehensive report on the migration",
            "conv-9",
        );
        let cross = current_task_for_conversation(&only_foreign, "conv-1").unwrap();
        assert_eq!(cross.conversation_id, "conv-9");
        // A conversation whose newest task was Completed (mark_completed_into
        // closes the whole lane) falls back to the newest eligible overall.
        let mut lane_closed = Vec::new();
        capture_into(&mut lane_closed, "write a comprehensive report", "conv-1");
        mark_completed_into(&mut lane_closed, "conv-1", None);
        capture_into(
            &mut lane_closed,
            "write a comprehensive report on zinc",
            "conv-3",
        );
        let after_close =
            current_task_for_conversation(&lane_closed, "conv-1").expect("fallback after close");
        assert_eq!(after_close.conversation_id, "conv-3");
    }

    #[test]
    fn child_agent_lanes_never_hijack_the_parent_conversation() {
        // Deliverable F (2026-11-18): child-agent execution isolation. A
        // child run's lane ("conv-1#agent-…") is a DIFFERENT conversation id
        // by exact match — a child's parked objective must never become the
        // parent thread's continuing task, and the parent's parked task must
        // never be consumed by a child's "proceed".
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 3000 word article on tea history",
            "conv-1",
        );
        capture_into(
            &mut tasks,
            "write a detailed summary document of the research brief",
            "conv-1#agent-7",
        );
        let parent = current_task_for_conversation(&tasks, "conv-1").unwrap();
        assert!(
            parent.goal.contains("article on tea history"),
            "parent lane stays the parent's goal, not the child's: {parent:?}"
        );
        assert_eq!(parent.conversation_id, "conv-1");
        let child = current_task_for_conversation(&tasks, "conv-1#agent-7").unwrap();
        assert_eq!(child.conversation_id, "conv-1#agent-7");
        assert!(
            child.goal.contains("summary document"),
            "child lane keeps its own objective"
        );
        // A second child of the same parent keeps ITS lane separate too.
        capture_into(
            &mut tasks,
            "write a long whitepaper for the second child",
            "conv-1#agent-9",
        );
        assert!(
            current_task_for_conversation(&tasks, "conv-1#agent-9")
                .unwrap()
                .goal
                .contains("whitepaper for the second child"),
            "each child lane resolves independently"
        );
        // Parent resolution unaffected by both children.
        assert!(current_task_for_conversation(&tasks, "conv-1")
            .unwrap()
            .goal
            .contains("tea history"));
    }

    #[test]
    fn many_parked_tasks_across_many_conversations_stay_isolated() {
        // Deliverable F (2026-11-18): the isolation invariant at scale —
        // six parked tasks across five conversations with mixed statuses
        // (Active, Interrupted, Completed) resolve per-lane with no
        // cross-inheritance, and no unrelated parked objective is ever
        // inherited by a fresh conversation beyond the documented newest-
        // eligible fallback for an UNKNOWN conversation.
        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 3000 word article on tea history",
            "conv-a",
        );
        capture_into(
            &mut tasks,
            "prepare a comprehensive report on zinc pricing",
            "conv-b",
        ); // newer, foreign
        capture_into(
            &mut tasks,
            "write a detailed guide for garden controllers",
            "conv-c",
        );
        mark_interrupted_into(&mut tasks, "conv-c");
        capture_into(
            &mut tasks,
            "write an extensive thesis on migration planning",
            "conv-d",
        );
        mark_completed_into(&mut tasks, "conv-d", None); // closed lane
        capture_into(
            &mut tasks,
            "write a full newsletter for the digest tuning",
            "conv-e",
        );
        // Every known lane resolves to ITS OWN goal — interrupted stays the
        // lane's eligible task (resumable), completed falls back newest.
        let a = current_task_for_conversation(&tasks, "conv-a").unwrap();
        assert!(a.goal.contains("tea history"));
        let b = current_task_for_conversation(&tasks, "conv-b").unwrap();
        assert!(b.goal.contains("zinc"));
        let c = current_task_for_conversation(&tasks, "conv-c").unwrap();
        assert!(c.goal.contains("garden"));
        assert!(matches!(c.status, ActiveTaskStatus::Interrupted));
        // conv-d's lane is closed by completion; the newest eligible
        // (conv-e) serves the fallback documented above.
        let after_close = current_task_for_conversation(&tasks, "conv-d").unwrap();
        assert!(after_close.goal.contains("newsletter"));
        let e = current_task_for_conversation(&tasks, "conv-e").unwrap();
        assert!(e.goal.contains("newsletter"));
        // conv-a — parked BEFORE three newer objectives were added — still
        // resolves to its own task, no recency bias across lanes.
        assert!(current_task_for_conversation(&tasks, "conv-a")
            .unwrap()
            .goal
            .contains("tea history"));
        // And a completely fresh conversation inherits nothing by design
        // beyond the newest-eligible fallback for an unknown id — the
        // goal-LEG read (the anchor surface) returns None for it instead.
        let dir = tempfile::tempdir().unwrap();
        let vault = status_test_vault(dir.path());
        let cell = Mutex::new(Some(vault));
        assert!(
            current_goal_leg(&cell, "conv-fresh").is_none(),
            "an empty ledger never invents a goal for a fresh conversation"
        );
    }

    #[test]
    fn ledger_survives_vault_reopen_and_stays_conversation_keyed() {
        // Deliverable F (2026-11-18): resumed conversation + model switch.
        // The ledger is keyed by conversation id ALONE — a model switch in
        // the same thread cannot orphan or duplicate a parked task, and a
        // fully re-opened vault (the vault re-locks between turns; a resumed
        // conversation re-reads) still resolves the SAME task.
        let dir = tempfile::tempdir().unwrap();
        let vault_path = dir.path().join("UNOONE");
        let _ = Vault::create(&vault_path, b"synthetic-active-task-pw").unwrap();
        let mut vault = Vault::open(&vault_path).unwrap();
        vault.unlock(b"synthetic-active-task-pw").unwrap();
        let cell = Mutex::new(Some(vault));
        capture(
            &cell,
            "draft a 300 word report on solar energy",
            "conv-resume",
        );
        // A second, DIFFERENT-conversation capture does not disturb the lane.
        capture(
            &cell,
            "prepare a comprehensive document on the zinc meeting",
            "conv-other",
        );
        // The model switch is a no-op BY KEY: the ledger stores
        // conversation_id, never a model identity — resolve twice as if two
        // models took turns in the thread; both see the same goal.
        assert_eq!(
            current_goal_leg(&cell, "conv-resume").as_deref(),
            Some("draft a 300 word report on solar energy"),
            "first model in the thread"
        );
        assert_eq!(
            current_goal_leg(&cell, "conv-resume").as_deref(),
            Some("draft a 300 word report on solar energy"),
            "second model in the same thread — same key, same task"
        );
        {
            // Simulate the between-turns re-join: drop the open vault, then
            // reopen from disk (the vault re-locks between turns) — the
            // parked task must survive on disk, keyed to its conversation.
            let mut guard = cell.lock().unwrap();
            // intentionally dropped: simulates the vault handle going away
            let _dangling = guard.take().expect("vault was open");
        }
        let reopened = Vault::open(&vault_path).unwrap();
        *cell.lock().unwrap() = Some(reopened);
        {
            let mut guard = cell.lock().unwrap();
            guard
                .as_mut()
                .expect("reopened")
                .unlock(b"synthetic-active-task-pw")
                .unwrap();
        }
        assert_eq!(
            current_goal_leg(&cell, "conv-resume").as_deref(),
            Some("draft a 300 word report on solar energy"),
            "the resumed conversation re-reads its parked task from the vault"
        );
        // The foreign lane did not leak in either.
        assert_eq!(
            current_goal_leg(&cell, "conv-other").as_deref(),
            Some("prepare a comprehensive document on the zinc meeting")
        );
    }

    #[test]
    fn doc_create_receipt_scan_is_conservative() {
        assert_eq!(doc_create_receipt_from_trail(&[]), None);
        assert_eq!(
            doc_create_receipt_from_trail(&["Creating document brief.docx".to_owned()]),
            Some("brief.docx".to_owned())
        );
        assert_eq!(
            doc_create_receipt_from_trail(&[
                "reading page".to_owned(),
                "Creating document Architectural_Blueprint.docx".to_owned()
            ]),
            Some("Architectural_Blueprint.docx".to_owned())
        );
        // A task-shaped goal that never wrote is None → no completion.
        assert_eq!(
            doc_create_receipt_from_trail(&["prose about creating docs".to_owned()]),
            None
        );
    }

    #[test]
    fn completed_receipt_requires_a_paired_done_result() {
        // The HOLE-2 trace: call receipt present but the call FAILED.
        let failed = vec![
            ("call".to_owned(), "Creating document invoice".to_owned()),
            (
                "result".to_owned(),
                "Failed: target is a directory".to_owned(),
            ),
            (
                "call".to_owned(),
                "Creating document article.docx".to_owned(),
            ),
            (
                "result".to_owned(),
                "Done: created article.docx — real DOCX (812 bytes)".to_owned(),
            ),
        ];
        // The failed receipt must NOT complete the task; the paired Done
        // receipt is the only honest completion.
        let steps = vec![
            ("call".to_owned(), "Creating document invoice".to_owned()),
            (
                "result".to_owned(),
                "Failed: target is a directory".to_owned(),
            ),
        ];
        assert!(verified_document_artifacts_from_steps(&steps).is_empty());
        assert_eq!(
            verified_document_artifacts_from_steps(&failed),
            vec!["article.docx".to_owned()]
        );
        // The result must actually name the pending artifact.
        let drifted = vec![
            ("call".to_owned(), "Creating document brief.docx".to_owned()),
            (
                "result".to_owned(),
                "Done: created other.docx — plain text (10 bytes)".to_owned(),
            ),
        ];
        assert!(verified_document_artifacts_from_steps(&drifted).is_empty());
    }

    #[test]
    fn write_receipt_covers_fs_writes_and_refuses_failed_and_missing() {
        // An honest plain fs.write is a verified write (the clamp must never
        // punish a real write reported without the doc chip):
        let honest = vec![
            (
                "call".to_owned(),
                "Writing C:/Users/alexa/Desktop/report.md (1200 bytes)".to_owned(),
            ),
            ("result".to_owned(), "Done: wrote 1200 bytes".to_owned()),
        ];
        assert!(verified_write_receipt_from_steps(&honest));
        // A failed write is NOT a receipt (HOLE-2 discipline):
        let failed = vec![
            (
                "call".to_owned(),
                "Writing C:/tmp/x.txt (5 bytes)".to_owned(),
            ),
            ("result".to_owned(), "Failed: permission denied".to_owned()),
        ];
        assert!(!verified_write_receipt_from_steps(&failed));
        // A call with NO adjacent result is not a receipt:
        let orphan = vec![("call".to_owned(), "Creating document brief.pdf".to_owned())];
        assert!(!verified_write_receipt_from_steps(&orphan));
        // Reads and empty trails are not receipts:
        let read = vec![
            ("call".to_owned(), "Reading C:/notes.md".to_owned()),
            ("result".to_owned(), "Done: 84 bytes".to_owned()),
        ];
        assert!(!verified_write_receipt_from_steps(&read));
        assert!(!verified_write_receipt_from_steps(&[]));
    }

    #[test]
    fn stopped_first_run_task_still_rides_over_a_newer_foreign_one() {
        // Owner acceptance test 5, live-failed 2026-11-16: a FIRST task-shaped
        // turn stopped mid-run captured NOTHING (capture ran on clean runs
        // only) — so "proceed" fell through the empty same-conversation lane
        // to a foreign conversation's newer task and resumed the zinc report
        // in the tea-history thread. The stopped-first cure composes the
        // existing pure halves; this pins the composition: the stopped run's
        // goal is recorded (Active), then the same lane is preferred forever.
        let mut tasks = Vec::new();
        // Err-arm capture on the cancelled path:
        capture_into(
            &mut tasks,
            "prepare a comprehensive report on Indian tea history with 10 sections",
            "conv-tea",
        );
        assert_eq!(tasks.len(), 1);
        let restored = current_task_for_conversation(&tasks, "conv-tea").expect("restored");
        assert_eq!(restored.conversation_id, "conv-tea");
        assert!(restored.goal.contains("tea history"));
        // The foreign conversation's newer standing task does NOT displace:
        capture_into(
            &mut tasks,
            "prepare a comprehensive report on Q3 zinc pricing trends",
            "conv-zinc",
        );
        let again = current_task_for_conversation(&tasks, "conv-tea").expect("same lane wins");
        assert!(again.goal.contains("tea history"), "never the zinc task");
        // And the zinc lane still resolves to zinc:
        assert!(current_task_for_conversation(&tasks, "conv-zinc")
            .unwrap()
            .goal
            .contains("zinc"));
    }

    #[test]
    fn claim_scan_catches_the_live_fabrication_and_stays_quiet_on_plain_answers() {
        // The EXACT live fabrication of 2026-11-16 (owner test 3, zero tool
        // runs, file disproven on disk):
        let fabricated = "I have saved the updated solar energy adoption outline to your \
desktop as unoone-solar-outline.md.\n\nFile Created:\n\\\\?\\C:\\Users\\alexa\\Desktop\\unoone-solar-outline.md";
        assert!(output_claims_file_write(fabricated));
        // Prose-only variants:
        assert!(output_claims_file_write(
            "I have saved your outline as notes.md."
        ));
        assert!(output_claims_file_write(
            "Done — I created it at ./out/report.docx"
        ));
        // Plain answers never trigger the clamp scan:
        for plain in [
            "13 * 13 = 169.",
            "File formatting varies between docx and pdf readers.",
            "I will draft the outline first, then save it once you approve the plan.",
            "The article should be comprehensive; want me to plan it now?",
        ] {
            assert!(!output_claims_file_write(plain), "must NOT claim: {plain}");
        }
    }

    #[test]
    fn restriction_claim_scan_catches_false_desktop_limitation() {
        let false_claim = "System Limitation Notice\nDirect write access to the Desktop/ folder was restricted by the environment's system permissions. Rather than claiming the file was placed directly on your Desktop, here is the complete presentation.";
        assert!(output_claims_file_write_restricted(false_claim));
        assert!(output_claims_file_write_restricted(
            "I cannot write to your Desktop because permission was denied."
        ));
        for plain in [
            "The Desktop folder contains three files.",
            "I saved the file to your Desktop.",
            "The presentation is ready.",
        ] {
            assert!(!output_claims_file_write_restricted(plain), "{plain}");
        }
    }

    #[test]
    fn w07_semantic_request_without_numeric_floor_needs_review() {
        let job = document_job_for_goal("Write a report about cocoa production").unwrap();
        assert!(!document_job_complete(&job, 10000, 8));
        let job = document_job_for_goal("Draft a report with references").unwrap();
        assert_eq!(job.reference_floor, 1);
        assert!(!document_job_complete(&job, 10000, 8));
        assert!(document_job_for_goal("read the PDF and summarize the references").is_none());
        assert!(document_job_for_goal("write a note").is_none());
    }

    #[test]
    fn long_document_job_tracks_word_and_section_floors() {
        assert_eq!(
            requested_word_floor("write a 4,000-word essay"),
            Some(4_000)
        );
        assert_eq!(
            requested_word_floor("write 5000 words about solar energy"),
            Some(5_000)
        );
        assert_eq!(requested_section_floor("with 7 sections"), Some(7));
        assert_eq!(
            requested_word_floor("extend the 900-word essay to 2,000 words"),
            Some(2_000),
            "the latest explicit target is the revision target"
        );

        let job = document_job_for_goal(
            "write a 4000 word essay on Gandhi with 7 sections and save it to Desktop",
        )
        .expect("long request creates a durable document job");
        assert_eq!(job.target_words, Some(4_000));
        assert_eq!(job.target_sections, Some(7));
        assert!(!document_job_complete(&job, 3_999, 7));
        assert!(!document_job_complete(&job, 4_000, 6));
        assert!(document_floors_met(&job, 4_000, 7));
        assert!(
            !document_job_complete(&job, 4_000, 7),
            "topic coverage requires review"
        );

        let mut tasks = Vec::new();
        capture_into(
            &mut tasks,
            "write a 4000 word essay on Gandhi with 7 sections and save it to Desktop",
            "conv-gandhi",
        );
        assert_eq!(
            tasks[0].document_job.as_ref().unwrap().target_words,
            Some(4_000)
        );
    }

    #[test]
    fn verified_document_receipts_keep_every_successful_chunk() {
        let steps = vec![
            ("call".to_owned(), "Creating document essay.md".to_owned()),
            (
                "result".to_owned(),
                "Done: created essay.md — plain text".to_owned(),
            ),
            ("call".to_owned(), "Creating document essay.md".to_owned()),
            (
                "result".to_owned(),
                "Done: appended to essay.md — plain text".to_owned(),
            ),
        ];
        assert_eq!(verified_document_artifacts_from_steps(&steps).len(), 2);
        let plain_write = vec![
            (
                "call".to_owned(),
                "Writing C:/Users/alexa/Desktop/essay.md (1200 bytes)".to_owned(),
            ),
            (
                "result".to_owned(),
                "Done: wrote 1200 bytes to C:/Users/alexa/Desktop/essay.md".to_owned(),
            ),
        ];
        assert_eq!(
            verified_document_artifacts_from_steps(&plain_write),
            vec!["C:/Users/alexa/Desktop/essay.md".to_owned()]
        );
    }
}

#[path = "journal08.rs"]
pub(crate) mod journal08;

#[cfg(feature = "smartbridge")]
#[path = "cloud_task_authorization.rs"]
pub(crate) mod cloud_task_authorization;
