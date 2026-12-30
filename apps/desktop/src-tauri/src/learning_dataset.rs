//! Dataset builder (Private Learning Engine Phase 3, primitive N8, plan
//! §Part H, 2026-11-08).
//!
//! Builds a TRAINING-PREP dataset manifest from exactly three pools:
//! - user-APPROVED correction examples (`learning_corrections::approved_examples`
//!   — the pair's corrected text is the ground truth; unverified model
//!   output is never training material);
//! - VERIFIED chat-lane procedures (`learning_skills`, verified receipts
//!   only — a proposal is never a dataset row);
//! - STAGED SOURCE MATERIAL from training-eligible sources
//!   (`learning_inbox` items whose registered source carries
//!   `training_eligible` — the explicit N5 training-consent lane is the
//!   only writer of that flag; retrieval-only sources never train).
//!
//! Every Part-H bullet is an explicit, testable step:
//! - examples: the two pools above, provenance on every row;
//! - dedupe: exact sha-256 duplicates REFUSE the build; cosine near-dups
//!   are EXCLUDED (the later row loses) only when the embed leaf is
//!   serving — without one the manifest honestly records
//!   `exact-sha-256-only (embedder unavailable)` and no similarity claims;
//! - PII/secret filter: deterministic flag patterns (emails, long digit
//!   runs, private-key blocks, token prefixes) — flagged rows are
//!   QUARANTINED (excluded, listed by digest + reason), never silently
//!   included; a build that quarantines EVERYTHING fails honestly;
//! - leakage-safe split BY SOURCE GROUP: a row's group is its
//!   conversation/origin identity, and the whole group travels together —
//!   the split is a deterministic hash bucket per GROUP, so revisions of
//!   the same material never straddle train/eval;
//! - tokenizer honesty: token counts stay `None`/UNVERIFIED until a real
//!   GGUF tokenizer read exists (the pinned artifacts declare no vocab and
//!   no tokenizer bytes are decoded in this phase); char counts recorded,
//!   never an estimate pretending to be tokens.
//!
//! The manifest's id is CONTENT-DERIVED (`lds-` + a SHA-256 prefix over
//! the workspace, base and ordered row snapshots): the same material rebuilt against the same
//! base refreshes ONE record; any change in rows or base is a new build.
//!
//! Model-agnostic (plan §3A-U1/U7): the base is a DIGEST hashed from a
//! real artifact path, never a name.

use crate::documents;
use crate::learning_corrections;
use crate::learning_skills;
use unoone_vault_core::{Record, RecordType, Vault};

pub const LEARNING_DATASET_KIND: &str = "learning_dataset";
/// Bump on a shape change; the loader accepts older schemas that still parse.
pub const LEARNING_DATASET_SCHEMA: u32 = 1;
/// A built, filter-passed manifest. NOT a training approval — weight
/// training begins only behind the Phase-4 owner gates (G1–G3).
pub const DATASET_STATUS_READY: &str = "ready";
/// The near-duplicate band (plan Part H; the inbox's proven 0.92 rule).
pub const NEAR_DUPLICATE_COSINE: f32 = 0.92;
pub const DUPE_SCAN_EMBEDDING: &str = "embedding-cosine";
pub const DUPE_SCAN_EXACT_ONLY: &str = "exact-sha-256-only (embedder unavailable)";
/// The tokenizer honesty string recorded in every manifest.
pub const TOKENIZATION_UNVERIFIED: &str =
    "unverified (no GGUF tokenizer decoded in this build); character counts only";
/// Eval share: group-hash buckets 0..=19 of 100 travel to the eval side.
pub const EVAL_BUCKETS: u32 = 20;
/// One dataset manifest's total payload bound (rows + quarantine lists).
pub const MAX_DATASET_BYTES: usize = 512 * 1024;

/// The optional embedder used for near-dup scans (`peek_embed_service` in
/// the caller; `None` ⇒ the honest exact-only scan).
pub type Embedder<'a> = &'a dyn Fn(&str) -> Option<Vec<f32>>;

/// One dataset row: text + provenance + its leakage group.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DatasetRow {
    /// "correction_example" | "skill_procedure" | "source_material"
    pub kind: String,
    /// The row's text (a corrected pair's text, or a procedure's steps).
    pub content: String,
    /// sha256 over the exact text — dedupe + identity.
    pub content_sha256: String,
    /// The leakage group: material from the same source stays in ONE
    /// partition (plan Part H).
    pub group: String,
    /// Correction id / skill id — the row's provenance.
    pub origin_ref: String,
    pub char_count: usize,
    /// NEVER estimated; `None` until a real GGUF tokenizer decodes the text.
    pub token_count: Option<u32>,
    /// The verified procedure's receipt timestamp, for procedure rows.
    pub receipt_at: Option<String>,
    /// A2 completions-only masking (2026-11-12, QLoRA research memo): the
    /// ORIGINAL side of a correction pair. The trainer masks loss to the
    /// completion (`content`) tokens; `None` (procedures) trains full-text
    /// continuation exactly as before. Backward-compatible: older staged
    /// datasets deserialize with `None` and stay full-text.
    #[serde(default)]
    pub prompt: Option<String>,
}

/// A quarantined row: excluded, recorded, human-readable reason.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct QuarantinedRow {
    pub content_sha256: String,
    pub kind: String,
    pub origin_ref: String,
    pub reason: String,
}

/// A near-duplicate exclusion: kept = the first row's digest; lost = the
/// later row's; cosine = how close they were (flag, never a merge).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NearDupExcluded {
    pub kept_sha256: String,
    pub lost_sha256: String,
    pub cosine: f32,
}

/// The full manifest written to the vault (kind-tagged MEMORY record).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LearningDatasetManifest {
    pub kind: String,
    pub schema: u32,
    /// Short display/lookup key; launch checks the full snapshot below.
    pub dataset_id: String,
    /// Legacy manifests remain readable for history, never launchable.
    #[serde(default)]
    pub snapshot_sha256: Option<String>,
    /// The base model's artifact digest this manifest is FOR (Part K shape).
    pub base_sha256: String,
    pub status: String,
    /// The honesty statement above, recorded verbatim.
    pub tokenization: String,
    pub row_count: usize,
    /// Groups per partition (whole groups, never rows, straddle nothing).
    pub train_groups: Vec<String>,
    pub eval_groups: Vec<String>,
    pub dupe_scan: String,
    pub quarantine: Vec<QuarantinedRow>,
    pub near_dup_excluded: Vec<NearDupExcluded>,
    pub workspace: String,
    pub created_at: String,
    pub updated_at: String,
}

pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

pub fn sha256_hex(text: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(text.as_bytes());
    hex64(&digest)
}

fn hex64(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Deterministic PII/secret flags. These are FLAG patterns (deliberately
/// conservative) — a flagged row is quarantined for the human to see, and
/// a false positive costs a row, not a privacy leak.
pub fn pii_secret_flags(text: &str) -> Vec<String> {
    let mut flags = Vec::new();
    let has_word = |needle: &str| text.contains(needle);
    // Scan runs once, not the entire surrounding word for every '@'.
    // Punctuation and short local parts (e.g. <a@b.co>) still count.
    for run in
        text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | '+' | '@')))
    {
        let mut parts = run.split('@');
        let mut previous = parts.next().unwrap_or_default();
        for part in parts {
            if !previous.is_empty() && part.contains('.') {
                flags.push("email-shaped text".to_string());
                break;
            }
            previous = part;
        }
        if !flags.is_empty() {
            break;
        }
    }
    // Long digit runs (phone/account-like).
    if text
        .split(|c: char| !c.is_ascii_digit())
        .any(|run| run.len() >= 7)
    {
        flags.push("long digit run (possible phone/account number)".to_string());
    }
    if has_word("PRIVATE KEY-----") || has_word("BEGIN RSA") || has_word("BEGIN OPENSSH") {
        flags.push("private-key block".to_string());
    }
    for prefix in ["sk-", "ghp_", "xoxb-", "AKIA"] {
        if has_word(prefix) {
            flags.push(format!("secret-token prefix '{}'", prefix));
        }
    }
    flags.sort();
    flags.dedup();
    flags
}

/// The row's leakage group — where the material came from, not what it says.
pub fn row_group(kind: &str, origin_ref: &str, conversation_id: Option<&str>) -> String {
    match kind {
        "correction_example" => conversation_id.unwrap_or(origin_ref).to_string(),
        "skill_procedure" => origin_ref.to_string(),
        other => format!("{}:{}", other, origin_ref),
    }
}

/// Deterministic split: a WHOLE group is eval iff its bucket (first 8 bytes
/// of the group's sha256, little-endian) falls in the first `EVAL_BUCKETS`
/// of 100. Same group → same partition, forever; sha256 keeps an
/// adversarial group string from being bucket-ground (one derivation law
/// for every identity in the lane — audit 2026-11-08).
pub fn group_is_eval(group: &str) -> bool {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(group.as_bytes());
    let h = u64::from_le_bytes(digest[..8].try_into().expect("8 bytes"));
    (h % 100) < u64::from(EVAL_BUCKETS)
}

/// Assemble the manifest from the two pools (the command layer reads the
/// vault via `collect_rows_from_vault` and calls this — pure and testable).
fn quarantine_rows(rows: &mut Vec<DatasetRow>) -> Vec<QuarantinedRow> {
    let mut quarantine: Vec<QuarantinedRow> = Vec::new();
    rows.retain(|row| {
        let mut flags = pii_secret_flags(&row.content);
        // Masking prompt loss does not prevent disclosure to the worker.
        if let Some(prompt) = &row.prompt {
            flags.extend(
                pii_secret_flags(prompt)
                    .into_iter()
                    .map(|f| format!("prompt: {f}")),
            );
        }
        if flags.is_empty() {
            true
        } else {
            quarantine.push(QuarantinedRow {
                content_sha256: row.content_sha256.clone(),
                kind: row.kind.clone(),
                origin_ref: row.origin_ref.clone(),
                reason: format!("quarantined: {}", flags.join("; ")),
            });
            false
        }
    });
    quarantine
}

/// Material-only preview: no base identity, staged source grants, model,
/// persisted manifest or worker. Never project row text, origins or digests.
pub(crate) fn preview_rows(mut rows: Vec<DatasetRow>) -> serde_json::Value {
    let candidates = rows.len();
    let bytes = rows.iter().fold(0usize, |n, r| {
        n.saturating_add(r.content.len())
            .saturating_add(r.prompt.as_ref().map_or(0, String::len))
    });
    if bytes > MAX_DATASET_BYTES || candidates > 4096 {
        return serde_json::json!({"candidates":candidates,"eligible":false,"reason":"Preview exceeds 4096 rows or 512 KiB before quarantine. Reduce the material."});
    }
    let quarantine = quarantine_rows(&mut rows);
    let procedures = rows.iter().filter(|r| r.kind == "skill_procedure").count();
    let corrections = rows.len() - procedures;
    let mut seen = std::collections::HashSet::new();
    let duplicates = rows
        .iter()
        .filter(|r| !seen.insert(r.content_sha256.clone()))
        .count();
    let (train, eval): (Vec<_>, Vec<_>) = rows.into_iter().partition(|r| !group_is_eval(&r.group));
    let verdict = crate::training_dataset_admission::dataset_admission(&train, &eval);
    // Admission reasons may include digest prefixes. Only return gate names.
    let failed = verdict
        .gates
        .iter()
        .filter(|g| g.status != crate::training_dataset_admission::DatasetGateStatus::Pass)
        .map(|g| g.name)
        .collect::<Vec<_>>();
    serde_json::json!({"candidates": candidates, "corrections": corrections, "procedures": procedures,
        "quarantined": quarantine.len(), "exact_duplicates": duplicates, "measured": verdict.measured,
        "failed_gates": failed, "eligible": verdict.admitted && duplicates == 0,
        "scope":"personal approved corrections and verified procedures only", "tokenization": TOKENIZATION_UNVERIFIED,
        "min_train_rows":crate::training_dataset_admission::MIN_TRAIN_ROWS,
        "min_eval_rows":crate::training_dataset_admission::MIN_EVAL_ROWS,
        "embedding_scan":false, "material_only":true})
}

pub fn build_from_rows(
    base_sha256: &str,
    embedder: Option<Embedder<'_>>,
    workspace: &str,
    rows: Vec<DatasetRow>,
) -> Result<LearningDatasetManifest, String> {
    curate_rows(base_sha256, embedder, workspace, rows).map(|(manifest, _)| manifest)
}

fn curate_rows(
    base_sha256: &str,
    embedder: Option<Embedder<'_>>,
    workspace: &str,
    mut rows: Vec<DatasetRow>,
) -> Result<(LearningDatasetManifest, Vec<DatasetRow>), String> {
    if !is_sha256_hex(base_sha256) {
        return Err("base_sha256 must be a 64-hex digest (read it live from the artifact)".into());
    }
    if !learning_corrections::valid_workspace(workspace) {
        return Err(format!(
            "workspace must be '{}' or '{}'",
            learning_corrections::WORKSPACE_PERSONAL,
            learning_corrections::WORKSPACE_COMPANY
        ));
    }
    if rows.is_empty() {
        return Err(
            "Nothing to build from: the pool has no approved examples, verified procedures, or training-eligible source material.".into(),
        );
    }
    // Stable order independent of vault enumeration, including which near-copy wins.
    rows.sort_by(|a, b| {
        (&a.kind, &a.origin_ref, &a.content_sha256).cmp(&(
            &b.kind,
            &b.origin_ref,
            &b.content_sha256,
        ))
    });
    if rows
        .iter()
        .any(|r| sha256_hex(&r.content) != r.content_sha256)
    {
        return Err("Dataset row digest does not match its text; rebuild from the source.".into());
    }
    // PII/secret quarantine (flag → excluded, listed, never silent).
    let quarantine = quarantine_rows(&mut rows);
    if rows.is_empty() {
        return Err(format!(
            "Every candidate row was quarantined ({} entries, reasons on the flagged digests). Nothing usable remains — fix the flagged texts and rebuild.",
            quarantine.len()
        ));
    }
    let payload_bytes: usize = rows
        .iter()
        .map(|r| r.content.len() + r.prompt.as_ref().map_or(0, String::len))
        .sum();
    if payload_bytes > MAX_DATASET_BYTES {
        return Err(format!(
            "The dataset payload is {} bytes; one build carries at most {} — split the material or raise the bound CONSCIOUSLY, never with clipping.",
            payload_bytes, MAX_DATASET_BYTES
        ));
    }
    // Exact duplicates refuse the build (identity, not suppression).
    let mut seen: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    for row in &rows {
        if let Some(first) = seen.get(row.content_sha256.as_str()) {
            return Err(format!(
                "Exact duplicate content in the pools: {} (first from '{}') repeats from '{}' — one text, one row; remove the repeat and rebuild.",
                &row.content_sha256[..12], first, row.origin_ref
            ));
        }
        seen.insert(row.content_sha256.as_str(), row.origin_ref.as_str());
    }
    // Near-duplicate exclusion (only with a live embedder).
    let mut near_dup_excluded: Vec<NearDupExcluded> = Vec::new();
    if let Some(embed) = embedder {
        let mut kept_texts: Vec<(String, Vec<f32>)> = Vec::new();
        let mut survivors: Vec<DatasetRow> = Vec::new();
        for row in rows.drain(..) {
            // Never report a complete cosine scan when a row was skipped or
            // the embedding service changed dimensions partway through.
            let vector =
                embed(&row.content).ok_or("Dataset embedding unavailable; retry the build.")?;
            if !vector.iter().all(|x| x.is_finite())
                || !vector.iter().any(|x| *x != 0.0)
                || kept_texts
                    .first()
                    .is_some_and(|(_, v)| v.len() != vector.len())
            {
                return Err("Dataset embedding invalid or inconsistent; retry the build.".into());
            }
            let mut dup_of: Option<(String, f32)> = None;
            for (digest, kept_vec) in &kept_texts {
                let score = crate::semantic_memory::cosine(&vector, kept_vec);
                if score >= NEAR_DUPLICATE_COSINE {
                    dup_of = Some((digest.clone(), score));
                    break;
                }
            }
            if let Some((kept, score)) = dup_of {
                near_dup_excluded.push(NearDupExcluded {
                    kept_sha256: kept,
                    lost_sha256: row.content_sha256.clone(),
                    cosine: score,
                });
                continue;
            }
            kept_texts.push((row.content_sha256.clone(), vector));
            survivors.push(row);
        }
        rows = survivors;
    }
    // Leakage-safe split by GROUP: whole groups travel to one partition.
    let mut train_groups = Vec::new();
    let mut eval_groups = Vec::new();
    for row in &rows {
        let group = &row.group;
        if group_is_eval(group) {
            if !eval_groups.contains(group) {
                eval_groups.push(group.clone());
            }
        } else if !train_groups.contains(group) {
            train_groups.push(group.clone());
        }
    }
    // Hash the complete staged rows (including prompts, origins and receipts),
    // workspace, normalized base and split. JSON supplies field boundaries.
    let snapshot = serde_json::to_string(&(
        "learning-snapshot-v1",
        workspace,
        base_sha256.to_ascii_lowercase(),
        &rows,
        &train_groups,
        &eval_groups,
    ))
    .map_err(|e| format!("Dataset snapshot encoding failed: {e}"))?;
    let digest = sha256_hex(&snapshot);
    let now = now_iso();
    let manifest = LearningDatasetManifest {
        kind: LEARNING_DATASET_KIND.to_string(),
        schema: LEARNING_DATASET_SCHEMA,
        dataset_id: format!("lds-{}", &digest[..16]),
        snapshot_sha256: Some(digest),
        base_sha256: base_sha256.to_lowercase(),
        status: DATASET_STATUS_READY.to_string(),
        tokenization: TOKENIZATION_UNVERIFIED.to_string(),
        row_count: rows.len(),
        train_groups,
        eval_groups,
        dupe_scan: if embedder.is_some() {
            DUPE_SCAN_EMBEDDING.to_string()
        } else {
            DUPE_SCAN_EXACT_ONLY.to_string()
        },
        quarantine,
        near_dup_excluded,
        workspace: workspace.to_string(),
        created_at: now.clone(),
        updated_at: now,
    };
    validate_dataset_manifest(&manifest)?;
    Ok((manifest, rows))
}

pub(crate) fn personal_preview_rows(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<DatasetRow> {
    reviewed_rows(vault_root, vault, learning_corrections::WORKSPACE_PERSONAL)
}

fn reviewed_rows(vault_root: &std::path::Path, vault: &Vault, workspace: &str) -> Vec<DatasetRow> {
    let mut rows = Vec::new();
    // First pass: corrections set the leakage-group ledger, keyed by
    // correction id, so a procedure promoted from a workflow pair travels
    // in the SAME group as its source — the split can never separate
    // a procedure from the material it was derived from.
    // Workspace axis (audit 2026-11-08): the pools are filtered on the
    // build's declared axis, so a company-workspace correction or procedure
    // can never ride into a personal-labeled manifest (or vice versa).
    let corrections = learning_corrections::approved_examples(vault_root, vault);
    let mut group_by_correction: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for correction in corrections.iter().filter(|c| c.workspace == workspace) {
        let group = row_group(
            "correction_example",
            &correction.correction_id,
            correction.conversation_id.as_deref(),
        );
        group_by_correction.insert(correction.correction_id.clone(), group.clone());
        rows.push(DatasetRow {
            kind: "correction_example".to_string(),
            content: correction.corrected_text.clone(),
            content_sha256: sha256_hex(&correction.corrected_text),
            group,
            origin_ref: correction.correction_id.clone(),
            char_count: correction.corrected_text.chars().count(),
            token_count: None,
            receipt_at: None,
            // A2 (2026-11-12): the pair's ORIGINAL side becomes the prompt;
            // the trainer masks loss to the completion tokens.
            prompt: Some(correction.original_text.clone()),
        });
    }
    for skill in learning_skills::load_learning_skills_from_vault(vault_root, vault) {
        if skill.status != learning_skills::STATUS_VERIFIED
            || learning_skills::validate_learning_skill(&skill).is_err()
            || skill
                .origin_correction_id
                .as_ref()
                .is_some_and(|id| !group_by_correction.contains_key(id))
        {
            continue; // a proposal is never a dataset row (Part G/H)
        }
        if skill.workspace != workspace {
            continue; // the axis is decided by the build, not by the record
        }
        // Leakage: promoted procedures inherit their origin's group.
        let group = skill
            .origin_correction_id
            .as_deref()
            .and_then(|id| group_by_correction.get(id))
            .cloned()
            .unwrap_or_else(|| row_group("skill_procedure", &skill.skill_id, None));
        rows.push(DatasetRow {
            kind: "skill_procedure".to_string(),
            content: skill.steps.clone(),
            content_sha256: sha256_hex(&skill.steps),
            group,
            origin_ref: skill.skill_id.clone(),
            char_count: skill.steps.chars().count(),
            token_count: None,
            receipt_at: skill.receipt.as_ref().map(|r| r.verified_at.clone()),
            // A procedure has no prompt side; it stays full-text
            // continuation (the A2 mask applies to correction pairs only).
            prompt: None,
        });
    }
    rows
}

/// The two pools, read fresh from the vault (the honest scan — no cache).
pub fn collect_rows_from_vault(
    vault_root: &std::path::Path,
    vault: &Vault,
    workspace: &str,
) -> Vec<DatasetRow> {
    // Product availability is distinct from the source consent checked below.
    if !crate::beta_scope::LOCAL_TRAINING {
        return Vec::new();
    }
    let mut rows = reviewed_rows(vault_root, vault, workspace);
    // Third pool (2026-11-13, QLoRA acceptance round): STAGED SOURCE
    // MATERIAL from sources the owner explicitly authorized for weight
    // training (`training_eligible` — the N5 consent lane is its only
    // writer, so the flag itself is the recorded consent; a
    // retrieval-only source's material can never ride into a training
    // dataset). Only genuinely staged items enter: status is the
    // staging lane's own gate, and the build's dedupe/quarantine/pass
    // applies to them like every other pool.
    let sources_by_id: std::collections::HashMap<String, crate::learning_sources::LearningSource> =
        crate::learning_sources::load_learning_sources_from_vault(vault_root, vault)
            .into_iter()
            .map(|s| (s.source_id.clone(), s))
            .collect();
    for item in crate::learning_inbox::load_learning_inbox_from_vault(vault_root, vault) {
        if item.status != crate::learning_inbox::STATUS_STAGED {
            continue; // consumed/promoted items are no longer staging material
        }
        let source = match sources_by_id.get(&item.source_id) {
            Some(s) => s,
            None => continue, // a registry-leftover staging record never trains
        };
        if !source.training_eligible || source.workspace != workspace {
            continue;
        }
        // Chunks and revisions from one registered source stay together.
        rows.push(DatasetRow {
            kind: "source_material".to_string(),
            content: item.text.clone(),
            content_sha256: item.content_sha256.clone(),
            group: row_group("source_material", &source.source_id, None),
            origin_ref: format!("{}/{}", source.source_id, item.item_id),
            char_count: item.text.chars().count(),
            token_count: None,
            receipt_at: None,
            prompt: None,
        });
    }
    if workspace == crate::learning_corrections::WORKSPACE_PERSONAL {
        rows.extend(chat_memory_training_rows(vault_root, vault));
    }
    rows
}

pub const CHAT_MEMORY_TRAINING_CONSENT_KIND: &str = "chat_memory_training_consent";
pub const CHAT_MEMORY_TRAINING_CONSENT_SCHEMA: u32 = 1;
pub const CHAT_MEMORY_TRAINING_CONSENT_SENTENCE: &str =
    "I authorize UnoOne to use my selected chat conversations as local training data on this machine.";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChatMemoryTrainingConsent {
    pub kind: String,
    pub schema: u32,
    pub granted: bool,
    pub excluded_conversations: Vec<String>,
    pub updated_at: String,
}

fn valid_conversation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

pub fn load_chat_memory_training_consent(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Option<ChatMemoryTrainingConsent> {
    let mut best: Option<ChatMemoryTrainingConsent> = None;
    for entry in documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, bytes)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone || record.record_type != RecordType::Memory {
            continue;
        }
        let Ok(consent) = serde_json::from_slice::<ChatMemoryTrainingConsent>(&bytes) else {
            continue;
        };
        if consent.kind != CHAT_MEMORY_TRAINING_CONSENT_KIND
            || consent.schema != CHAT_MEMORY_TRAINING_CONSENT_SCHEMA
            || consent
                .excluded_conversations
                .iter()
                .any(|id| !valid_conversation_id(id))
        {
            continue;
        }
        let newer = best.as_ref().is_none_or(|old| {
            chrono::DateTime::parse_from_rfc3339(&consent.updated_at)
                .ok()
                .zip(chrono::DateTime::parse_from_rfc3339(&old.updated_at).ok())
                .is_some_and(|(new, old)| new > old)
        });
        if newer {
            best = Some(consent);
        }
    }
    best
}

pub fn grant_chat_memory_training_consent(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    sentence: &str,
    excluded_conversations: Vec<String>,
) -> Result<ChatMemoryTrainingConsent, String> {
    if sentence.trim() != CHAT_MEMORY_TRAINING_CONSENT_SENTENCE {
        return Err("chat-memory training consent must be the exact recorded sentence".into());
    }
    if excluded_conversations.len() > 256
        || excluded_conversations
            .iter()
            .any(|id| !valid_conversation_id(id))
    {
        return Err("excluded conversation ids are invalid or exceed the bound".into());
    }
    if vault.vault_root() != vault_root {
        return Err("chat-memory consent vault changed".into());
    }
    for entry in documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, bytes)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone || record.record_type != RecordType::Memory {
            continue;
        }
        if serde_json::from_slice::<ChatMemoryTrainingConsent>(&bytes)
            .is_ok_and(|c| c.kind == CHAT_MEMORY_TRAINING_CONSENT_KIND)
        {
            vault
                .delete_record(&entry.record_id, "DESKTOP", "chat-memory-consent-superseded")
                .map_err(|e| format!("chat-memory consent tombstone failed: {e}"))?;
        }
    }
    let consent = ChatMemoryTrainingConsent {
        kind: CHAT_MEMORY_TRAINING_CONSENT_KIND.to_string(),
        schema: CHAT_MEMORY_TRAINING_CONSENT_SCHEMA,
        granted: true,
        excluded_conversations,
        updated_at: now_iso(),
    };
    let mut record = Record::new(RecordType::Memory, "DESKTOP", "chat-memory-training");
    record.record_id = uuid::Uuid::new_v4().to_string();
    let bytes = serde_json::to_vec(&consent).map_err(|e| e.to_string())?;
    vault
        .write_record(record, &bytes)
        .map_err(|e| format!("chat-memory consent write failed: {e}"))?;
    Ok(consent)
}

pub fn revoke_chat_memory_training_consent(
    vault: &mut Vault,
    vault_root: &std::path::Path,
) -> Result<usize, String> {
    if vault.vault_root() != vault_root {
        return Err("chat-memory consent vault changed".into());
    }
    let mut removed = 0usize;
    for entry in documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, bytes)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone || record.record_type != RecordType::Memory {
            continue;
        }
        if serde_json::from_slice::<ChatMemoryTrainingConsent>(&bytes)
            .is_ok_and(|c| c.kind == CHAT_MEMORY_TRAINING_CONSENT_KIND)
        {
            vault
                .delete_record(&entry.record_id, "DESKTOP", "chat-memory-consent-revoked")
                .map_err(|e| format!("chat-memory consent revoke failed: {e}"))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn chat_memory_training_rows(vault_root: &std::path::Path, vault: &Vault) -> Vec<DatasetRow> {
    let Some(consent) = load_chat_memory_training_consent(vault_root, vault) else {
        return Vec::new();
    };
    if !consent.granted {
        return Vec::new();
    }
    let excluded: std::collections::HashSet<&str> = consent
        .excluded_conversations
        .iter()
        .map(String::as_str)
        .collect();
    let mut rows = Vec::new();
    for thread in crate::chat_memory::list_chat_threads(vault_root, vault, 200) {
        if excluded.contains(thread.id.as_str()) {
            continue;
        }
        for turn in crate::chat_memory::recall_thread_turns(vault_root, vault, &thread.id, 500) {
            if turn.schema != crate::chat_memory::CHAT_TURN_SCHEMA
                || turn.user_message.trim().is_empty()
                || turn.assistant_message.trim().is_empty()
                || crate::learning_skills::runtime09::reserved(&turn.user_message)
            {
                continue;
            }
            let combined = format!("{}\n\n{}", turn.user_message, turn.assistant_message);
            if !pii_secret_flags(&combined).is_empty() {
                continue;
            }
            rows.push(DatasetRow {
                kind: "chat_memory".to_string(),
                content: turn.assistant_message.clone(),
                content_sha256: sha256_hex(&turn.assistant_message),
                group: row_group("chat_memory", &thread.id, Some(&thread.id)),
                origin_ref: format!("{}/{}", thread.id, turn.timestamp),
                char_count: turn.assistant_message.chars().count(),
                token_count: None,
                receipt_at: None,
                prompt: Some(turn.user_message.clone()),
            });
        }
    }
    rows
}

/// A group is not a row allowlist. Reapply the privacy filters and frozen
/// near-duplicate decisions without relying on an embedder being online.
/// Only the exact original eligible rows and split may reach staging.
pub fn rederive_partitions(
    manifest: &LearningDatasetManifest,
    mut live: Vec<DatasetRow>,
) -> Result<(Vec<DatasetRow>, Vec<DatasetRow>), String> {
    validate_dataset_manifest(manifest)?;
    if manifest.snapshot_sha256.is_none() {
        return Err("Legacy dataset lacks a row snapshot; rebuild before training.".into());
    }
    let excluded: std::collections::HashSet<_> = manifest
        .near_dup_excluded
        .iter()
        .map(|d| d.lost_sha256.as_str())
        .collect();
    live.retain(|r| !excluded.contains(r.content_sha256.as_str()));
    let (fresh, rows) = curate_rows(&manifest.base_sha256, None, &manifest.workspace, live)?;
    if fresh.snapshot_sha256 != manifest.snapshot_sha256
        || fresh.dataset_id != manifest.dataset_id
        || fresh.row_count != manifest.row_count
        || fresh.train_groups != manifest.train_groups
        || fresh.eval_groups != manifest.eval_groups
    {
        return Err(
            "Eligible dataset rows, provenance or split changed; rebuild before training.".into(),
        );
    }
    Ok(rows.into_iter().partition(|r| !group_is_eval(&r.group)))
}

pub fn validate_dataset_manifest(item: &LearningDatasetManifest) -> Result<(), String> {
    if item.kind != LEARNING_DATASET_KIND || item.schema != LEARNING_DATASET_SCHEMA {
        return Err("kind/schema mismatch".into());
    }
    if !item.dataset_id.starts_with("lds-")
        || item.dataset_id.len() != 20
        || !item.dataset_id[4..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("dataset_id must be `lds-` + 16 hex characters".into());
    }
    if !is_sha256_hex(&item.base_sha256) {
        return Err("base_sha256 must be a 64-hex digest".into());
    }
    if item.status != DATASET_STATUS_READY {
        return Err(format!("status must be '{}'", DATASET_STATUS_READY));
    }
    if item.tokenization != TOKENIZATION_UNVERIFIED {
        return Err("an unverified tokenization statement is mandatory — estimates never masquerade as tokens".into());
    }
    if item.workspace != learning_corrections::WORKSPACE_PERSONAL
        && item.workspace != learning_corrections::WORKSPACE_COMPANY
    {
        return Err(format!(
            "workspace must be '{}' or '{}'",
            learning_corrections::WORKSPACE_PERSONAL,
            learning_corrections::WORKSPACE_COMPANY
        ));
    }
    if item.row_count == 0 {
        return Err("an empty dataset never manifests".into());
    }
    if item.created_at.trim().is_empty() || item.updated_at.trim().is_empty() {
        return Err("created_at and updated_at must be set".into());
    }
    Ok(())
}

/// Storage convention mirrors the other learning records (kind-tagged
/// MEMORY records, tombstone-then-write, newest-`updated_at`-wins).
pub fn scan_dataset_manifests(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<(String, LearningDatasetManifest)> {
    const SCAN_LIMIT: usize = 8192;
    let mut out = Vec::new();
    for entry in documents::scan_record_metadata(vault_root)
        .into_iter()
        .take(SCAN_LIMIT)
    {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone {
            continue;
        }
        let Ok(item) = serde_json::from_slice::<LearningDatasetManifest>(&plaintext) else {
            continue;
        };
        if item.kind != LEARNING_DATASET_KIND {
            continue;
        }
        out.push((entry.record_id, item));
    }
    out
}

pub fn load_dataset_manifests_from_vault(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<LearningDatasetManifest> {
    let mut best: std::collections::HashMap<String, LearningDatasetManifest> =
        std::collections::HashMap::new();
    for (_, item) in scan_dataset_manifests(vault_root, vault) {
        match best.get(&item.dataset_id) {
            Some(current) if current.updated_at >= item.updated_at => {}
            _ => {
                best.insert(item.dataset_id.clone(), item);
            }
        }
    }
    let mut out: Vec<LearningDatasetManifest> = best.into_values().collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.dataset_id.cmp(&b.dataset_id))
    });
    out
}

fn write_dataset_record(vault: &mut Vault, item: &LearningDatasetManifest) -> Result<(), String> {
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let content =
        serde_json::to_vec(item).map_err(|e| format!("Dataset manifest encode failed: {}", e))?;
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Dataset manifest write failed: {}", e))?;
    Ok(())
}

/// Save one manifest: an identical rebuild refreshes its record; a new
/// content identity writes its own.
pub fn save_dataset_manifest_to_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    item: &LearningDatasetManifest,
) -> Result<LearningDatasetManifest, String> {
    if !crate::beta_scope::LOCAL_TRAINING {
        return Err("Local training dataset preparation is unavailable in this build.".into());
    }
    validate_dataset_manifest(item)?;
    let exists = scan_dataset_manifests(vault_root, vault)
        .into_iter()
        .any(|(_, current)| current.dataset_id == item.dataset_id);
    if exists {
        let _ = remove_dataset_manifest_from_vault(vault, vault_root, &item.dataset_id)?;
    }
    write_dataset_record(vault, item)?;
    Ok(item.clone())
}

/// Tombstone every record carrying `dataset_id`. Bytes stay on disk.
pub fn remove_dataset_manifest_from_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    dataset_id: &str,
) -> Result<usize, String> {
    let mut removed = 0;
    for (record_id, item) in scan_dataset_manifests(vault_root, vault) {
        if item.dataset_id == dataset_id {
            vault
                .delete_record(&record_id, "DESKTOP", "learning-dataset-removed")
                .map_err(|e| format!("Dataset remove failed: {}", e))?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_memory_training_is_opt_in_and_excludes_conversations() {
        let (mut vault, _dir, root) = test_vault();
        let session = uuid::Uuid::new_v4().to_string();
        let turn = crate::chat_memory::ChatTurn::new(&session, "What is 2+2?", "4");
        crate::chat_memory::save_chat_turn_to_vault(&mut vault, &turn).unwrap();
        assert!(chat_memory_training_rows(&root, &vault).is_empty());
        grant_chat_memory_training_consent(
            &mut vault,
            &root,
            CHAT_MEMORY_TRAINING_CONSENT_SENTENCE,
            vec![session.clone()],
        )
        .unwrap();
        assert!(chat_memory_training_rows(&root, &vault).is_empty());
        grant_chat_memory_training_consent(
            &mut vault,
            &root,
            CHAT_MEMORY_TRAINING_CONSENT_SENTENCE,
            vec![],
        )
        .unwrap();
        let rows = chat_memory_training_rows(&root, &vault);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].kind, "chat_memory");
        assert_eq!(rows[0].prompt.as_deref(), Some("What is 2+2?"));
        revoke_chat_memory_training_consent(&mut vault, &root).unwrap();
        assert!(chat_memory_training_rows(&root, &vault).is_empty());
    }

    fn test_vault() -> (Vault, tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let vault_root = dir.path().join("UNOONE");
        Vault::create(&vault_root, b"learning-dataset-test-pw").expect("create test vault");
        let mut vault = Vault::open(&vault_root).expect("open test vault");
        vault
            .unlock(b"learning-dataset-test-pw")
            .expect("unlock test vault");
        (vault, dir, vault_root)
    }

    const BASE: &str = "740185b21d2200000000000000000000000000000000000000000000000000aa";

    fn correction_row(text: &str, conv: &str, id: &str) -> DatasetRow {
        DatasetRow {
            kind: "correction_example".to_string(),
            content: text.to_string(),
            content_sha256: sha256_hex(text),
            group: row_group("correction_example", id, Some(conv)),
            origin_ref: id.to_string(),
            char_count: text.chars().count(),
            token_count: None,
            receipt_at: None,
            prompt: None,
        }
    }

    fn skill_row(steps: &str, id: &str) -> DatasetRow {
        DatasetRow {
            kind: "skill_procedure".to_string(),
            content: steps.to_string(),
            content_sha256: sha256_hex(steps),
            group: row_group("skill_procedure", id, None),
            origin_ref: id.to_string(),
            char_count: steps.chars().count(),
            token_count: None,
            receipt_at: Some("2026-11-08T13:00:00Z".to_string()),
            prompt: None,
        }
    }

    #[test]
    fn material_preview_quarantines_prompts_and_never_returns_identifiers() {
        assert!(!pii_secret_flags("<a@b.co>").is_empty());
        let mut first = correction_row("private answer", "private group", "private origin");
        first.prompt = Some("contact owner@example.com".into());
        let second = correction_row("private response", "private group", "private origin");
        let digest = second.content_sha256.clone();
        let preview = preview_rows(vec![first, second.clone(), second]);
        assert_eq!(preview["quarantined"], 1);
        assert_eq!(preview["exact_duplicates"], 1);
        assert_eq!(preview["eligible"], false);
        let wire = preview.to_string();
        for forbidden in ["private", "owner@example.com", &digest[..12]] {
            assert!(!wire.contains(forbidden));
        }
    }

    #[test]
    fn pools_are_exact_corrections_and_verified_skills_only() {
        let (mut vault, _dir, root) = test_vault();
        // One approved example + one unapproved pair; one verified + one
        // proposed procedure — only the honest two land.
        let approved = learning_corrections::learning_correction_new(
            "say 5 degrees",
            "say 5 kelvin",
            learning_corrections::TYPE_FACTUAL,
            Some("conv-1".into()),
            Some("turn-1".into()),
            learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("correction");
        let _ = learning_corrections::capture_learning_correction_to_vault(
            &mut vault, &root, &approved,
        )
        .expect("capture");
        let _ = learning_corrections::approve_learning_correction_from_vault(
            &mut vault,
            &root,
            &approved.correction_id,
        )
        .expect("approve");
        let unapproved = learning_corrections::learning_correction_new(
            "it says 5",
            "it should say 5 kelvin",
            learning_corrections::TYPE_FACTUAL,
            Some("conv-2".into()),
            None,
            learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("correction 2");
        let _ = learning_corrections::capture_learning_correction_to_vault(
            &mut vault,
            &root,
            &unapproved,
        )
        .expect("capture 2");
        let skill = learning_skills::learning_skill_new(
            "Kettle steps",
            "1. Fill the kettle.\n2. Boil the water.",
            None,
            learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("skill");
        let _ = learning_skills::save_learning_skill_to_vault(&mut vault, &root, &skill)
            .expect("save skill");
        let _ =
            learning_skills::verify_learning_skill_from_vault(&mut vault, &root, &skill.skill_id)
                .expect("verify skill");

        let rows = collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_PERSONAL);
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|r| r.kind == "correction_example"
            && r.content == "say 5 kelvin"
            && r.group == "conv-1"));
        assert!(rows.iter().any(|r| r.kind == "skill_procedure"
            && r.origin_ref == skill.skill_id
            && r.receipt_at.is_some()));
        // An unverified proposal never materializes as a row.
        let proposed = learning_skills::learning_skill_new(
            "Unsafe steps",
            "1. Do it another way.",
            None,
            learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("skill 2");
        let _ = learning_skills::save_learning_skill_to_vault(&mut vault, &root, &proposed)
            .expect("save skill 2");
        let rows2 =
            collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_PERSONAL);
        assert_eq!(rows2.len(), 2, "proposed procedures are excluded");
        // A promoted procedure inherits its origin correction's leakage
        // group rather than making a new one.
        let promoted = learning_skills::learning_skill_new(
            "Steps from the workflow pair",
            "1. Boil first.\n2. Pour after.",
            Some(approved.correction_id.clone()),
            learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("promoted skill");
        let _ = learning_skills::save_learning_skill_to_vault(&mut vault, &root, &promoted)
            .expect("save promoted");
        let _ = learning_skills::verify_learning_skill_from_vault(
            &mut vault,
            &root,
            &promoted.skill_id,
        )
        .expect("verify promoted");
        let rows3 =
            collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_PERSONAL);
        let preview = preview_rows(personal_preview_rows(&root, &vault));
        assert_eq!(preview["candidates"], rows3.len());
        assert_eq!(preview["eligible"], false);
        let promoted_group = rows3
            .iter()
            .find(|r| r.kind == "skill_procedure" && r.origin_ref == promoted.skill_id)
            .map(|r| r.group.clone())
            .expect("promoted row");
        assert_eq!(
            promoted_group, "conv-1",
            "trained procedure travels with its source"
        );
    }

    #[test]
    fn leakage_split_whole_groups_travel_and_rebuilds_are_deterministic() {
        let rows = vec![
            correction_row("say 5 kelvin", "conv-a", "lcr-1111111111111111"),
            correction_row("water boils at 100", "conv-a", "lcr-2222222222222222"),
            correction_row("kettles whistle", "conv-b", "lcr-3333333333333333"),
            skill_row("1. Open the ledger.", "lsk-4444444444444444"),
        ];
        let first = build_from_rows(
            BASE,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            rows.clone(),
        )
        .expect("build");
        assert_eq!(first.row_count, 4);
        // Both conv-a rows are in the SAME partition — groups never split.
        let in_a_train = first.train_groups.iter().any(|g| g == "conv-a");
        let in_a_eval = first.eval_groups.iter().any(|g| g == "conv-a");
        assert!(in_a_train ^ in_a_eval, "conv-a must be whole");
        // The split is a function of the group alone — deterministic.
        assert_eq!(group_is_eval("conv-a"), group_is_eval("conv-a"));
        let second = build_from_rows(
            BASE,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            rows.clone(),
        )
        .expect("rebuild");
        assert_eq!(first.dataset_id, second.dataset_id, "content-derived id");
        assert_eq!(first.eval_groups, second.eval_groups);
        assert_eq!(first.train_groups, second.train_groups);
        // A DIFFERENT base is a different manifest — never recycled.
        let other_base = format!("{:064x}", 77u128);
        let third = build_from_rows(
            &other_base,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            rows.clone(),
        )
        .expect("different base");
        assert_ne!(
            first.dataset_id, third.dataset_id,
            "base change = new manifest"
        );
        let ill_formed =
            build_from_rows("0123", None, learning_corrections::WORKSPACE_PERSONAL, rows)
                .expect_err("wrong shape base");
        assert!(ill_formed.contains("64-hex"), "{}", ill_formed);
    }

    #[test]
    fn incomplete_or_invalid_embedding_scan_cannot_claim_success() {
        for bad in [
            None,
            Some(vec![]),
            Some(vec![0.0]),
            Some(vec![f32::NAN]),
            Some(vec![1.0, 2.0]),
        ] {
            let rows = vec![
                correction_row("first", "shared", "a"),
                correction_row("second", "shared", "b"),
            ];
            let embed = |text: &str| {
                if text == "first" {
                    Some(vec![1.0])
                } else {
                    bad.clone()
                }
            };
            assert!(build_from_rows(BASE, Some(&embed), "personal", rows)
                .unwrap_err()
                .contains("embedding"));
        }
    }

    #[test]
    fn same_group_exclusions_do_not_return_at_launch() {
        let a = correction_row("clean", "shared", "a");
        let b = correction_row("near copy", "shared", "b");
        let mut c = correction_row("safe answer", "shared", "c");
        c.prompt = Some("contact person@example.org".into());
        let mut rows = vec![a, b, c];
        let embed = |_: &str| Some(vec![1.0]);
        let m = build_from_rows(BASE, Some(&embed), "personal", rows.clone()).unwrap();
        assert_eq!(m.quarantine.len(), 1);
        assert!(m.quarantine[0].reason.contains("prompt:"));
        assert_eq!(m.near_dup_excluded.len(), 1);
        rows.reverse();
        let (train, eval) = rederive_partitions(&m, rows).unwrap();
        let kept: Vec<_> = train.into_iter().chain(eval).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].content, "clean");
    }

    #[test]
    fn snapshot_refuses_row_drift_revocation_split_edits_and_legacy_builds() {
        let mut a = correction_row("first", "shared", "a");
        a.prompt = Some("original".into());
        let rows = vec![a, correction_row("second", "shared", "b")];
        let mut m = build_from_rows(BASE, None, "personal", rows.clone()).unwrap();
        assert!(rederive_partitions(&m, rows[..1].to_vec()).is_err());
        let mut edited = rows.clone();
        edited[0].prompt = Some("changed".into());
        assert!(rederive_partitions(&m, edited).is_err());
        let mut added = rows.clone();
        added.push(correction_row("third", "shared", "c"));
        assert!(rederive_partitions(&m, added).is_err());
        m.eval_groups.push("shared".into());
        assert!(rederive_partitions(&m, rows.clone()).is_err());
        m.eval_groups.pop();
        m.snapshot_sha256 = None;
        assert!(rederive_partitions(&m, rows).is_err());
    }

    #[test]
    fn snapshot_binds_workspace_and_verification_receipt() {
        let mut row = skill_row("steps", "procedure");
        let personal = build_from_rows(BASE, None, "personal", vec![row.clone()]).unwrap();
        let company = build_from_rows(BASE, None, "company", vec![row.clone()]).unwrap();
        assert_ne!(personal.dataset_id, company.dataset_id);
        row.receipt_at = Some("2026-11-09T13:00:00Z".into());
        assert!(rederive_partitions(&personal, vec![row]).is_err());
    }

    #[test]
    fn prompt_bytes_count_against_dataset_budget() {
        let mut a = correction_row("answer", "shared", "a");
        a.prompt = Some("p".repeat(MAX_DATASET_BYTES));
        assert!(build_from_rows(BASE, None, "personal", vec![a])
            .unwrap_err()
            .contains("payload"));
    }

    #[test]
    fn pii_and_secrets_quarantine_and_empty_pools_fail_honestly() {
        let flagged = correction_row(
            "Email me at ops@teammail.com or phone 5551234567.",
            "conv-pii",
            "lcr-5555555555555555",
        );
        let clean = correction_row("say 5 kelvin", "conv-clean", "lcr-6666666666666666");
        let out = build_from_rows(
            BASE,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            vec![flagged, clean],
        )
        .expect("build with one flagged row");
        assert_eq!(out.row_count, 1, "the flagged row is excluded");
        assert_eq!(out.quarantine.len(), 1);
        assert!(
            out.quarantine[0].reason.contains("email-shaped"),
            "{}",
            out.quarantine[0].reason
        );
        assert!(
            out.quarantine[0].reason.contains("long digit run"),
            "{}",
            out.quarantine[0].reason
        );
        // A clean row carries NO flags — the filter never over-fires.
        assert!(pii_secret_flags("say 5 kelvin").is_empty());
        let empty = build_from_rows(
            BASE,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            Vec::new(),
        )
        .expect_err("empty pool");
        assert!(empty.contains("Nothing to build from"), "{}", empty);
        let all_flagged = vec![correction_row(
            "sk-AAAA1111AAAA1111AAAA1111AAAA1111",
            "conv-s",
            "lcr-7777777777777777",
        )];
        let err = build_from_rows(
            BASE,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            all_flagged,
        )
        .expect_err("everything quarantined");
        assert!(
            err.contains("Every candidate row was quarantined"),
            "{}",
            err
        );
        let clean2 = correction_row("say 5 kelvin", "conv-clean", "lcr-8888888888888888");
        let bad_base = build_from_rows(
            "0123",
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            vec![clean2],
        )
        .expect_err("bad base");
        assert!(bad_base.contains("64-hex"), "{}", bad_base);
    }

    #[test]
    fn exact_duplicates_refuse_and_near_duplicates_exclude_only_via_the_embedder() {
        let a = correction_row("say 5 kelvin", "conv-a", "lcr-1111111111111111");
        let repeated = correction_row("say 5 kelvin", "conv-b", "lcr-2222222222222222");
        let err = build_from_rows(
            BASE,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            vec![a, repeated],
        )
        .expect_err("exact dup");
        assert!(err.contains("Exact duplicate content"), "{}", err);
        // No embedder: the honest exact-only note, no similarity claims.
        let solo_vec: Vec<DatasetRow> = vec![correction_row(
            "say 5 kelvin",
            "conv-a",
            "lcr-3333333333333333",
        )];
        let exact_only = build_from_rows(
            BASE,
            None,
            learning_corrections::WORKSPACE_PERSONAL,
            solo_vec,
        )
        .expect("exact-only");
        assert_eq!(exact_only.dupe_scan, DUPE_SCAN_EXACT_ONLY);
        assert!(exact_only.near_dup_excluded.is_empty());
        // With a bag embedder, the paraphrase of the same text is EXCLUDED
        // (flagged, never a merge) when it is nearly identical.
        let bag_embed = |text: &str| -> Option<Vec<f32>> {
            let word_runs = [
                "kelvin".len() as f32,
                "boil".len() as f32,
                "water".len() as f32,
            ];
            let normalized: Vec<f32> = word_runs
                .iter()
                .map(|w: &f32| {
                    if text.to_lowercase().contains("kelvin") {
                        *w
                    } else {
                        0.0
                    }
                })
                .collect();
            let total: f32 = normalized.iter().map(|v| v * v).sum();
            let norm = total.sqrt();
            if norm <= 0.0 {
                Some(vec![0.0; normalized.len()])
            } else {
                Some(normalized.iter().map(|v| v / norm).collect())
            }
        };
        let near = correction_row("SAY 5 KELVIN", "conv-near", "lcr-4444444444444444");
        let with_embed = vec![
            correction_row("say 5 kelvin", "conv-a", "lcr-5555555555555555"),
            near,
        ];
        let flagged = build_from_rows(
            BASE,
            Some(&bag_embed),
            learning_corrections::WORKSPACE_PERSONAL,
            with_embed,
        )
        .expect("embedded build");
        assert_eq!(flagged.dupe_scan, DUPE_SCAN_EMBEDDING);
        assert_eq!(
            flagged.near_dup_excluded.len(),
            1,
            "the paraphrase was excluded, flagged"
        );
        assert!(flagged.near_dup_excluded[0].cosine >= NEAR_DUPLICATE_COSINE);
    }

    #[test]
    fn registry_round_trip_removal_tombstones_and_foreign_kinds_skip() {
        let (mut vault, _dir, root) = test_vault();
        let rows = vec![correction_row(
            "say 5 kelvin",
            "conv-a",
            "lcr-1111111111111111",
        )];
        let manifest = build_from_rows(BASE, None, learning_corrections::WORKSPACE_PERSONAL, rows)
            .expect("build");
        let saved = save_dataset_manifest_to_vault(&mut vault, &root, &manifest).expect("save");
        assert_eq!(saved.dataset_id, manifest.dataset_id);
        save_dataset_manifest_to_vault(&mut vault, &root, &manifest).expect("re-save");
        assert_eq!(load_dataset_manifests_from_vault(&root, &vault).len(), 1);
        // A foreign Memory record is skipped, never invented.
        let mut foreign = manifest.clone();
        foreign.kind = "assistant_task".to_string();
        foreign.dataset_id = "lds-0000000000000000".to_string();
        let rec = Record::new(RecordType::Memory, "DESKTOP", "test");
        vault
            .write_record(rec, &serde_json::to_vec(&foreign).unwrap())
            .expect("foreign write");
        assert_eq!(load_dataset_manifests_from_vault(&root, &vault).len(), 1);
        // Tombstoned removals re-register as fresh rows; absent removes 0.
        assert_eq!(
            remove_dataset_manifest_from_vault(&mut vault, &root, &manifest.dataset_id)
                .expect("rm"),
            1
        );
        assert_eq!(load_dataset_manifests_from_vault(&root, &vault).len(), 0);
        assert_eq!(
            remove_dataset_manifest_from_vault(&mut vault, &root, &manifest.dataset_id)
                .expect("rm2"),
            0
        );
        // Validation pins the honesty invariants.
        let mut bad = manifest.clone();
        bad.tokenization = "about 1 token per 4 chars".to_string();
        assert!(
            validate_dataset_manifest(&bad).is_err(),
            "token estimates refused"
        );
        let mut bad = manifest.clone();
        bad.status = "training_approved".to_string();
        assert!(validate_dataset_manifest(&bad).is_err());
        let mut bad = manifest;
        bad.row_count = 0;
        assert!(
            validate_dataset_manifest(&bad).is_err(),
            "empty manifests never written"
        );
    }

    // A2 completions-only masking (2026-11-12): the row's optional prompt
    // side must round-trip AND old staged datasets (a JSON line without the
    // field) must deserialize to `None` — never a hard error on old data.
    #[test]
    fn dataset_row_prompt_round_trip_and_backward_compatibility() {
        let mut row = correction_row("original question text", "conv-b", "lcr-2222222222222222");
        row.content = "the corrected answer text".to_string();
        row.prompt = Some("original question text".to_string());
        let line = serde_json::to_string(&row).expect("serialize with prompt");
        assert!(line.contains("original question text"));
        let back: DatasetRow = serde_json::from_str(&line).expect("round-trip");
        assert_eq!(back.prompt.as_deref(), Some("original question text"));
        let legacy = serde_json::from_str::<DatasetRow>(r#"{"kind":"skill_procedure","content":"steps only","content_sha256":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","group":"g","origin_ref":"o","char_count":10,"token_count":null,"receipt_at":null}"#).expect("legacy row without prompt field");
        assert_eq!(
            legacy.prompt, None,
            "legacy lines stay full-text continuation"
        );
    }

    // Third pool (2026-11-13, QLoRA acceptance round): training-eligible
    // staged source material becomes dataset rows; only the explicit N5
    // consent flag can ever open this gate.
    fn staged_item(source_id: &str, text: &str) -> crate::learning_inbox::LearningInboxItem {
        crate::learning_inbox::learning_inbox_item_new(
            source_id,
            "Test material",
            text,
            "owner-owned",
            vec![],
        )
        .expect("inbox item")
    }

    fn eligible_source(
        source_id: &str,
        workspace: &str,
        eligible: bool,
    ) -> crate::learning_sources::LearningSource {
        let mut src = crate::learning_sources::learning_source_new(
            source_id,
            "Test source",
            r"C:\Users\alexa\test-grant",
            workspace,
        )
        .expect("source");
        src.include_in_retrieval = true;
        src.training_eligible = eligible;
        src
    }

    #[test]
    fn training_eligible_source_material_becomes_rows() {
        let (mut vault, _dir, root) = test_vault();
        let src = eligible_source("publ-mat-1", learning_corrections::WORKSPACE_PERSONAL, true);
        crate::learning_sources::upsert_learning_source_to_vault(&mut vault, &root, &src)
            .expect("register source");
        let a = staged_item("publ-mat-1", "Alpha material paragraph about kettle care.");
        crate::learning_inbox::stage_learning_inbox_to_vault(&mut vault, &root, &a, None)
            .expect("stage a");
        let b = staged_item(
            "publ-mat-1",
            "Beta material paragraph about calendar hygiene.",
        );
        crate::learning_inbox::stage_learning_inbox_to_vault(&mut vault, &root, &b, None)
            .expect("stage b");

        let rows = collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_PERSONAL);
        assert!(
            personal_preview_rows(&root, &vault).is_empty(),
            "preview must never include previously staged Lab grants"
        );
        let material: Vec<&DatasetRow> = rows
            .iter()
            .filter(|r| r.kind == "source_material")
            .collect();
        assert_eq!(
            material.len(),
            2,
            "both staged chunks enter the pool: {:?}",
            material
        );
        assert!(
            material.iter().all(|r| r.prompt.is_none()),
            "source material stays full-text continuation"
        );
        assert!(
            material
                .iter()
                .all(|r| r.group.starts_with("source_material:")),
            "source leakage group: {:?}",
            material
        );
        assert_eq!(material[0].group, material[1].group);
        assert!(material.iter().any(|r| r.content.contains("Alpha")));
        assert!(
            material
                .iter()
                .any(|r| r.origin_ref.starts_with("publ-mat-1/")),
            "origin names the source"
        );
        let manifest = build_from_rows(BASE, None, "personal", rows).unwrap();
        crate::learning_sources::revoke_learning_source_from_vault(&mut vault, &root, "publ-mat-1")
            .unwrap();
        let remaining = collect_rows_from_vault(&root, &vault, "personal");
        assert!(rederive_partitions(&manifest, remaining).is_err());
    }

    #[test]
    fn retrieval_only_sources_never_enter_the_training_pool() {
        let (mut vault, _dir, root) = test_vault();
        let src = eligible_source(
            "retr-only-1",
            learning_corrections::WORKSPACE_PERSONAL,
            false,
        );
        crate::learning_sources::upsert_learning_source_to_vault(&mut vault, &root, &src)
            .expect("register source");
        let item = staged_item(
            "retr-only-1",
            "Retrieval-only paragraph that must not train.",
        );
        crate::learning_inbox::stage_learning_inbox_to_vault(&mut vault, &root, &item, None)
            .expect("stage");

        let rows = collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_PERSONAL);
        assert!(
            rows.is_empty(),
            "no training-eligible material, no rows: {:?}",
            rows
        );
    }

    #[test]
    fn workspace_axis_holds_for_source_material() {
        let (mut vault, _dir, root) = test_vault();
        let company = eligible_source("co-mat-1", learning_corrections::WORKSPACE_COMPANY, true);
        crate::learning_sources::upsert_learning_source_to_vault(&mut vault, &root, &company)
            .expect("register company source");
        let item = staged_item("co-mat-1", "Company material paragraph.");
        crate::learning_inbox::stage_learning_inbox_to_vault(&mut vault, &root, &item, None)
            .expect("stage");

        let personal =
            collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_PERSONAL);
        assert!(
            personal.is_empty(),
            "company material never rides a personal build"
        );
        let company_rows =
            collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_COMPANY);
        assert_eq!(company_rows.len(), 1);
    }

    #[test]
    fn consumed_items_and_unregistered_leftovers_never_train() {
        let (mut vault, _dir, root) = test_vault();
        let src = eligible_source("publ-mat-2", learning_corrections::WORKSPACE_PERSONAL, true);
        crate::learning_sources::upsert_learning_source_to_vault(&mut vault, &root, &src)
            .expect("register source");
        // The staging lane itself refuses a non-'staged' status, so a
        // consumed/promoted item can never re-enter the pool through
        // re-staging — and the pool reader additionally filters on the
        // status field, defense in depth.
        let mut consumed = staged_item(
            "publ-mat-2",
            "Promoted paragraph that left the staging lane.",
        );
        consumed.status = "note".to_string();
        crate::learning_inbox::stage_learning_inbox_to_vault(&mut vault, &root, &consumed, None)
            .expect_err("non-staged status must refuse staging");
        let mut orphan = staged_item("ghost-source", "Unregistered source paragraph.");
        orphan.source_id = "ghost-source".to_string();
        crate::learning_inbox::stage_learning_inbox_to_vault(&mut vault, &root, &orphan, None)
            .expect_err("unregistered source must refuse staging");

        let rows = collect_rows_from_vault(&root, &vault, learning_corrections::WORKSPACE_PERSONAL);
        assert!(
            rows.is_empty(),
            "only genuinely staged material trains: {:?}",
            rows
        );
    }
}

#[test]
fn unverified_or_orphaned_procedure_never_reaches_training_pool() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("trial");
    let pin = b"isolated-silt-09";
    Vault::create(&root, pin).unwrap();
    let mut v = Vault::open(&root).unwrap();
    v.unlock(pin).unwrap();
    let draft = learning_skills::learning_skill_new(
        "Reviewed invoice",
        "Read only the reference field.",
        Some("lcr-1111111111111111".to_owned()),
        "personal",
    )
    .unwrap();
    learning_skills::save_learning_skill_to_vault(&mut v, &root, &draft).unwrap();
    assert!(collect_rows_from_vault(&root, &v, "personal").is_empty());
    learning_skills::verify_learning_skill_from_vault(&mut v, &root, &draft.skill_id).unwrap();
    assert!(collect_rows_from_vault(&root, &v, "personal").is_empty());
    assert!(collect_rows_from_vault(&root, &v, "company").is_empty());
}
