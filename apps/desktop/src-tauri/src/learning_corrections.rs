//! Correction capture (Private Learning Engine Phase 2, plan §Part G,
//! primitive N3, 2026-11-07).
//!
//! The Skill lane's intake: an original-vs-corrected pair the user declares,
//! classified as factual / preference / workflow. Guarantees (plan §G):
//! - capture is a PAIR — both texts are captured, never a lone statement;
//! - REPEATED corrections build confidence: the same signature (type +
//!   normalized pair) bumps `repeat_count` on the existing record instead of
//!   creating a silent duplicate;
//! - a record only enters the "candidate example" pool when the USER
//!   approves it (`approve_…`); unverified AI output is never promoted by
//!   this module, ever;
//! - instant revocability: removal tombstones every live record carrying the
//!   id and later re-capture of the same pair starts fresh;
//! - no injected prompt reads this data except through the fence; the records
//!   are facts about user intent, not instructions to the assistant.
//!
//! Storage convention: encrypted vault MEMORY records tagged with a kind
//! string, newest-`updated_at`-wins per `correction_id` — the same pattern as
//! `learning_sources.rs` / `learning_inbox.rs`. No model names anywhere
//! (plan §3A-U1/U2).

use crate::documents;
use unoone_vault_core::{Record, RecordType, Vault};

pub const LEARNING_CORRECTION_KIND: &str = "learning_correction";
/// Bump on a shape change; the loader accepts older schemas that still parse.
pub const LEARNING_CORRECTION_SCHEMA: u32 = 1;
/// Fresh capture: pair recorded, not yet approved as a learning example.
pub const STATUS_CAPTURED: &str = "captured";
/// The user approved this pair as a candidate learning example (Part G step
/// 7). This is the ONLY promotion this module performs, and only on ask.
pub const STATUS_APPROVED_EXAMPLE: &str = "approved_example";
/// Declared correction types (plan Part G: separated, never merged).
pub const TYPE_FACTUAL: &str = "factual";
pub const TYPE_PREFERENCE: &str = "preference";
pub const TYPE_WORKFLOW: &str = "workflow";
pub const DECLARED_TYPES: [&str; 3] = [TYPE_FACTUAL, TYPE_PREFERENCE, TYPE_WORKFLOW];
/// Per text bound so a captured correction can never balloon the vault.
pub const MAX_TEXT_BYTES: usize = 256 * 1024;
/// Workspace axis (plan §O): every learning record carries one.
pub const WORKSPACE_PERSONAL: &str = "personal";
pub const WORKSPACE_COMPANY: &str = "company";

/// One captured correction: the user's original vs corrected pair.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LearningCorrection {
    pub kind: String,
    pub schema: u32,
    /// Stable id for this correction (`lcr-` + 16 hex chars).
    pub correction_id: String,
    /// Provenance (which conversation/turn) when captured from chat; optional
    /// so pasted corrections stay honest without inventing an origin.
    pub conversation_id: Option<String>,
    pub turn_ref: Option<String>,
    pub original_text: String,
    pub corrected_text: String,
    pub declared_type: String,
    /// Repetition evidence: how many times this exact pair was captured.
    pub repeat_count: u32,
    pub status: String,
    /// When (and only as) `approved_example`, when the user approved it.
    pub approved_at: Option<String>,
    pub workspace: String,
    pub captured_at: String,
    pub updated_at: String,
}

/// UTC ISO-8601 now (module-local; matches the other learning modules).
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn hex64(s: &str) -> String {
    use sha2::Digest;
    use std::fmt::Write;
    let digest = sha2::Sha256::digest(s.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{:02x}", b);
    }
    out
}

/// The repetition signature: declared type + normalized pair. Same
/// signature = the same correction, again.
fn signature(declared_type: &str, original: &str, corrected: &str) -> String {
    // Inject-proof derivation (audit 2026-11-08): hash components separately
    // to hex before joining, so a text containing the join delimiter cannot
    // make two different correction pairs share one signature.
    hex64(&format!(
        "{}\u{1f}{}\u{1f}{}",
        hex64(declared_type),
        hex64(original.trim()),
        hex64(corrected.trim())
    ))
}

pub fn valid_workspace(workspace: &str) -> bool {
    workspace == WORKSPACE_PERSONAL || workspace == WORKSPACE_COMPANY
}

pub fn validate_learning_correction(item: &LearningCorrection) -> Result<(), String> {
    if item.kind != LEARNING_CORRECTION_KIND || item.schema != LEARNING_CORRECTION_SCHEMA {
        return Err("kind/schema mismatch".to_string());
    }
    if !item.correction_id.starts_with("lcr-")
        || item.correction_id.len() != 20
        || !item.correction_id[4..]
            .bytes()
            .all(|b| b.is_ascii_hexdigit())
    {
        return Err("correction_id must be `lcr-` + 16 hex characters".into());
    }
    if let Some(id) = item.conversation_id.as_deref() {
        if id.trim().is_empty() || id.len() > 128 {
            return Err("conversation_id must be 1..=128 characters when given".into());
        }
    }
    if let Some(turn) = item.turn_ref.as_deref() {
        if turn.trim().is_empty() || turn.len() > 128 {
            return Err("turn_ref must be 1..=128 characters when given".into());
        }
    }
    for text in [&item.original_text, &item.corrected_text] {
        let bytes = text.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_TEXT_BYTES {
            return Err(format!(
                "each text must be 1..={} bytes (split long corrections)",
                MAX_TEXT_BYTES
            ));
        }
    }
    if item.original_text.trim() == item.corrected_text.trim() {
        return Err("corrected text is identical to the original; nothing to learn".into());
    }
    if !DECLARED_TYPES.contains(&item.declared_type.as_str()) {
        return Err(format!("declared_type must be one of {:?}", DECLARED_TYPES));
    }
    if item.repeat_count < 1 {
        return Err("repeat_count must be at least 1".into());
    }
    if item.status != STATUS_CAPTURED && item.status != STATUS_APPROVED_EXAMPLE {
        return Err(format!(
            "status must be '{}' or '{}'",
            STATUS_CAPTURED, STATUS_APPROVED_EXAMPLE
        ));
    }
    if item.status == STATUS_APPROVED_EXAMPLE && item.approved_at.is_none() {
        return Err("approved corrections must carry an approved_at timestamp".into());
    }
    if item.status == STATUS_CAPTURED && item.approved_at.is_some() {
        return Err("captured corrections must not carry an approval timestamp".into());
    }
    if !valid_workspace(&item.workspace) {
        return Err(format!(
            "workspace must be '{}' or '{}'",
            WORKSPACE_PERSONAL, WORKSPACE_COMPANY
        ));
    }
    if item.captured_at.trim().is_empty() || item.updated_at.trim().is_empty() {
        return Err("captured_at and updated_at must be set".into());
    }
    Ok(())
}

/// Deterministic id bound to the repetition signature + capture moment,
/// with a process-local disambiguator so two distinct capture events in
/// the SAME clock tick still get two ids (a same-timestamp collision would
/// make tombstone-then-recapture look like the same record; it is not).
static CAPTURE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn new_correction_id(sig: &str, captured_at: &str) -> String {
    let seq = CAPTURE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // sig is a fixed-length 64-hex sha256 chain (audit 2026-11-08), so its
    // length makes concatenation unambiguous on its own; the 0x1f separators
    // belt-and-tighten it (hex strings can never contain 0x1f). Truncating
    // the full digest to 16 hex preserves the pinned `lcr-` + 16 hex shape
    // while a targeted collision stays a 2^64 preimage (FNV was trivial).
    format!(
        "lcr-{}",
        &hex64(&format!("{}\u{1f}{}\u{1f}{}", sig, captured_at, seq))[..16]
    )
}

/// Build a fresh captured correction. `repeat_count` and status transitions
/// stay in `capture_learning_correction_to_vault`; this constructor is pure.
pub fn learning_correction_new(
    original_text: &str,
    corrected_text: &str,
    declared_type: &str,
    conversation_id: Option<String>,
    turn_ref: Option<String>,
    workspace: &str,
) -> Result<LearningCorrection, String> {
    let corrected = corrected_text.trim();
    let sig = signature(declared_type, original_text, corrected);
    let captured_at = now_iso();
    let item = LearningCorrection {
        kind: LEARNING_CORRECTION_KIND.to_string(),
        schema: LEARNING_CORRECTION_SCHEMA,
        correction_id: new_correction_id(&sig, &captured_at),
        conversation_id: conversation_id.map(|s| s.trim().to_string()),
        turn_ref: turn_ref.map(|s| s.trim().to_string()),
        original_text: original_text.trim().to_string(),
        corrected_text: corrected.to_string(),
        declared_type: declared_type.to_string(),
        repeat_count: 1,
        status: STATUS_CAPTURED.to_string(),
        approved_at: None,
        workspace: workspace.to_string(),
        captured_at,
        updated_at: now_iso(),
    };
    validate_learning_correction(&item)?;
    Ok(item)
}

/// One bounded scan over Memory records carrying the learning_correction
/// kind, EXCLUDING tombstones. Foreign kinds and foreign payloads are
/// skipped, never invented.
fn scan_corrections(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<(String, LearningCorrection)> {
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
        let Ok(item) = serde_json::from_slice::<LearningCorrection>(&plaintext) else {
            continue;
        };
        if item.kind != LEARNING_CORRECTION_KIND {
            continue;
        }
        out.push((entry.record_id, item));
    }
    out
}

/// List ACTIVE corrections, newest-`updated_at`-wins per id, newest first.
pub fn load_learning_corrections_from_vault(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<LearningCorrection> {
    let mut best: std::collections::HashMap<String, LearningCorrection> =
        std::collections::HashMap::new();
    for (_, item) in scan_corrections(vault_root, vault) {
        match best.get(&item.correction_id) {
            Some(current) if current.updated_at >= item.updated_at => {}
            _ => {
                best.insert(item.correction_id.clone(), item);
            }
        }
    }
    let mut out: Vec<LearningCorrection> = best.into_values().collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.correction_id.cmp(&b.correction_id))
    });
    out
}

/// Tombstone every active record carrying `correction_id`. Bytes stay on
/// disk. Re-capture afterwards starts fresh (repeat_count resets to 1).
pub fn remove_learning_correction_from_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    correction_id: &str,
) -> Result<usize, String> {
    let mut removed = 0;
    for (record_id, item) in scan_corrections(vault_root, vault) {
        if item.correction_id == correction_id {
            vault
                .delete_record(&record_id, "DESKTOP", "learning-correction-removed")
                .map_err(|e| format!("Learning correction remove failed: {}", e))?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn write_correction_record(vault: &mut Vault, item: &LearningCorrection) -> Result<(), String> {
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let content = serde_json::to_vec(item)
        .map_err(|e| format!("Learning correction encode failed: {}", e))?;
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Learning correction write failed: {}", e))?;
    Ok(())
}

/// Capture one correction pair:
/// 1. exact same-signature pair already ACTIVE → bump its `repeat_count`
///    (repetition evidence), preserving id/status/approval/captured_at;
/// 2. otherwise write a fresh `captured` record.
///
/// Approval is a separate, explicit, user-driven step.
pub fn capture_learning_correction_to_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    item: &LearningCorrection,
) -> Result<LearningCorrection, String> {
    validate_learning_correction(item)?;
    let existing = load_learning_corrections_from_vault(vault_root, vault);
    let sig = signature(
        &item.declared_type,
        &item.original_text,
        &item.corrected_text,
    );
    let mine = existing
        .iter()
        .find(|c| signature(&c.declared_type, &c.original_text, &c.corrected_text) == sig);
    if let Some(current) = mine {
        // Tombstone-then-write upsert preserving the durable fields.
        let _ = remove_learning_correction_from_vault(vault, vault_root, &current.correction_id)?;
        let mut bumped = current.clone();
        bumped.repeat_count = bumped
            .repeat_count
            .checked_add(1)
            .ok_or("repeat_count overflow")?;
        bumped.updated_at = now_iso();
        validate_learning_correction(&bumped)?;
        write_correction_record(vault, &bumped)?;
        return Ok(bumped);
    }
    let fresh_item = item.clone();
    write_correction_record(vault, &fresh_item)?;
    Ok(fresh_item)
}

/// User-approved promotion to `approved_example` (Part G step 7). This is
/// the ONLY status transition this module performs, and only on explicit
/// ask: capture → approved_example. Never the reverse via this fn.
pub fn approve_learning_correction_from_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    correction_id: &str,
) -> Result<LearningCorrection, String> {
    let existing = load_learning_corrections_from_vault(vault_root, vault);
    let Some(current) = existing
        .iter()
        .find(|c| c.correction_id == correction_id)
        .cloned()
    else {
        return Err("Unknown learning correction".to_string());
    };
    if current.status == STATUS_APPROVED_EXAMPLE {
        return Ok(current);
    }
    let _ = remove_learning_correction_from_vault(vault, vault_root, &current.correction_id)?;
    let mut approved = current;
    approved.status = STATUS_APPROVED_EXAMPLE.to_string();
    approved.approved_at = Some(now_iso());
    approved.updated_at = now_iso();
    validate_learning_correction(&approved)?;
    write_correction_record(vault, &approved)?;
    Ok(approved)
}

/// The candidate-example pool exactly as the plan defines it: user-approved
/// pairs only (returns ALL approved examples; the CALLER filters the workspace axis (the dataset build does)).
pub fn approved_examples(vault_root: &std::path::Path, vault: &Vault) -> Vec<LearningCorrection> {
    load_learning_corrections_from_vault(vault_root, vault)
        .into_iter()
        .filter(|c| c.status == STATUS_APPROVED_EXAMPLE)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault() -> (Vault, tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let vault_root = dir.path().join("UNOONE");
        Vault::create(&vault_root, b"learning-correction-test-pw").expect("create test vault");
        let mut vault = Vault::open(&vault_root).expect("open test vault");
        vault
            .unlock(b"learning-correction-test-pw")
            .expect("unlock test vault");
        (vault, dir, vault_root)
    }

    fn fresh(original: &str, corrected: &str, ty: &str) -> LearningCorrection {
        learning_correction_new(
            original,
            corrected,
            ty,
            Some("conv-1".into()),
            Some("turn-1".into()),
            WORKSPACE_PERSONAL,
        )
        .expect("correction builds")
    }

    // Adversarial audit 2026-11-08 (MED, delimiter injection): ("X\u{1f}Y","Z")
    // and ("X","Y\u{1f}Z") must NOT share a repetition signature — the second
    // pair must persist as its own correction, not silently bump the first.
    #[test]
    fn delimiter_injection_cannot_merge_two_correction_pairs() {
        let (mut vault, _dir, root) = test_vault();
        let first = learning_correction_new(
            "X\u{1f}Y",
            "Z",
            TYPE_FACTUAL,
            None,
            None,
            WORKSPACE_PERSONAL,
        )
        .expect("first builds");
        let first =
            capture_learning_correction_to_vault(&mut vault, &root, &first).expect("first save");
        let second = learning_correction_new(
            "X",
            "Y\u{1f}Z",
            TYPE_FACTUAL,
            None,
            None,
            WORKSPACE_PERSONAL,
        )
        .expect("second builds");
        let second =
            capture_learning_correction_to_vault(&mut vault, &root, &second).expect("second save");
        assert_ne!(
            first.correction_id, second.correction_id,
            "different pairs must be different corrections"
        );
        assert_eq!(first.repeat_count, 1);
        assert_eq!(second.repeat_count, 1);
    }

    #[test]
    fn capture_round_trip_repeat_bumps_and_id_is_stable() {
        let (mut vault, _dir, root) = test_vault();
        let first = fresh("say 5 degrees", "say 5 kelvin", TYPE_FACTUAL);
        let out = capture_learning_correction_to_vault(&mut vault, &root, &first).expect("capture");
        assert_eq!(out.repeat_count, 1);
        assert_eq!(out.status, STATUS_CAPTURED);
        assert_eq!(out.approved_at, None);
        assert_eq!(out.conversation_id.as_deref(), Some("conv-1"));
        // Same pair again → repeat evidence, SAME id, count 2.
        let again = fresh("say 5 degrees", "say 5 kelvin", TYPE_FACTUAL);
        let out = capture_learning_correction_to_vault(&mut vault, &root, &again).expect("repeat");
        assert_eq!(out.repeat_count, 2);
        assert_eq!(out.correction_id, first.correction_id);
        // Whitespace-only differences do not inflate the count.
        let spaced = learning_correction_new(
            "   say 5 degrees  ",
            " say 5 kelvin ",
            TYPE_FACTUAL,
            None,
            None,
            WORKSPACE_PERSONAL,
        )
        .expect("builds");
        let out = capture_learning_correction_to_vault(&mut vault, &root, &spaced)
            .expect("normalized repeat");
        assert_eq!(out.repeat_count, 3);
        // A different pair is its own record.
        let other = fresh("say 3 degrees", "say 3 celsius", TYPE_PREFERENCE);
        let out = capture_learning_correction_to_vault(&mut vault, &root, &other).expect("new");
        assert_eq!(out.repeat_count, 1);
        let loaded = load_learning_corrections_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].correction_id, other.correction_id, "newest first");
    }

    #[test]
    fn approval_is_explicit_and_only_forward() {
        let (mut vault, _dir, root) = test_vault();
        let item = fresh("write it like a", "write it like b", TYPE_WORKFLOW);
        let captured =
            capture_learning_correction_to_vault(&mut vault, &root, &item).expect("capture");
        assert!(approved_examples(&root, &vault).is_empty());
        let approved =
            approve_learning_correction_from_vault(&mut vault, &root, &captured.correction_id)
                .expect("approve");
        assert_eq!(approved.status, STATUS_APPROVED_EXAMPLE);
        assert!(approved.approved_at.is_some());
        let pool = approved_examples(&root, &vault);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool[0].correction_id, captured.correction_id);
        // Approval is idempotent-honest: an already-approved id returns it.
        let again =
            approve_learning_correction_from_vault(&mut vault, &root, &captured.correction_id)
                .expect("re-approve");
        assert_eq!(again.status, STATUS_APPROVED_EXAMPLE);
        assert_eq!(approved_examples(&root, &vault).len(), 1);
        // Unknown id → honest error.
        let err = approve_learning_correction_from_vault(&mut vault, &root, "lcr-dead0000000000")
            .expect_err("unknown id");
        assert!(err.contains("Unknown learning correction"), "{}", err);
    }

    #[test]
    fn remove_tombstones_and_re_capture_resets_repeat_evidence() {
        let (mut vault, _dir, root) = test_vault();
        let item = fresh("x original", "x corrected", TYPE_FACTUAL);
        let captured = capture_learning_correction_to_vault(&mut vault, &root, &item).expect("c1");
        let _ = capture_learning_correction_to_vault(&mut vault, &root, &item).expect("c2");
        assert_eq!(
            remove_learning_correction_from_vault(&mut vault, &root, &captured.correction_id)
                .expect("remove"),
            1
        );
        assert!(load_learning_corrections_from_vault(&root, &vault).is_empty());
        // Fresh capture after removal: NEW capture event, count 1, distinct
        // id (fresh build ⇒ distinct timestamp/seq bytes even on one tick).
        let rebuilt = fresh("x original", "x corrected", TYPE_FACTUAL);
        let again =
            capture_learning_correction_to_vault(&mut vault, &root, &rebuilt).expect("re-capture");
        assert_eq!(again.repeat_count, 1);
        assert_ne!(again.correction_id, captured.correction_id);
        assert_eq!(load_learning_corrections_from_vault(&root, &vault).len(), 1);
        // An absent id removes nothing, honestly.
        assert_eq!(
            remove_learning_correction_from_vault(&mut vault, &root, "lcr-never000000000")
                .expect("absent"),
            0
        );
    }

    #[test]
    fn validation_bounds_and_identical_pair_refusal() {
        let e = learning_correction_new("", "b", TYPE_FACTUAL, None, None, WORKSPACE_PERSONAL)
            .expect_err("empty original");
        assert!(e.contains("each text must be"), "{}", e);
        let e =
            learning_correction_new("same", "same", TYPE_FACTUAL, None, None, WORKSPACE_PERSONAL)
                .expect_err("identical pair");
        assert!(e.contains("identical to the original"), "{}", e);
        let e = learning_correction_new("a", "b", "made-up-type", None, None, WORKSPACE_PERSONAL)
            .expect_err("bad type");
        assert!(e.contains("declared_type"), "{}", e);
        let e = learning_correction_new("a", "b", TYPE_PREFERENCE, None, None, "firm-wide")
            .expect_err("bad workspace");
        assert!(e.contains("workspace"), "{}", e);
        let big = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(
            learning_correction_new(&big, "b", TYPE_FACTUAL, None, None, WORKSPACE_PERSONAL)
                .is_err()
        );
        let mut bad_status = fresh("a", "b", TYPE_WORKFLOW);
        bad_status.status = "promoted_silently".to_string();
        assert!(validate_learning_correction(&bad_status).is_err());
        let mut missing_stamp = fresh("a", "b", TYPE_WORKFLOW);
        missing_stamp.status = STATUS_APPROVED_EXAMPLE.to_string();
        assert!(validate_learning_correction(&missing_stamp).is_err());
        let mut phantom_stamp = fresh("a", "b", TYPE_WORKFLOW);
        phantom_stamp.approved_at = Some(now_iso());
        assert!(validate_learning_correction(&phantom_stamp).is_err());
        // A foreign Memory record with other content is skipped, not invented.
        let (mut vault, _dir, root) = test_vault();
        let mut foreign = fresh("f original", "f corrected", TYPE_FACTUAL);
        foreign.kind = "assistant_task".to_string();
        let rec = Record::new(RecordType::Memory, "DESKTOP", "test");
        let bytes = serde_json::to_vec(&foreign).unwrap();
        vault.write_record(rec, &bytes).expect("foreign write");
        capture_learning_correction_to_vault(
            &mut vault,
            &root,
            &fresh("real o", "real c", TYPE_FACTUAL),
        )
        .expect("capture");
        let loaded = load_learning_corrections_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].original_text, "real o");
    }

    #[test]
    fn same_pair_different_type_is_two_corrections() {
        // The declared type is part of the repetition signature: one pair as
        // a factual correction and the same pair as a preference are two
        // separate corrections with their own evidence.
        let (mut vault, _dir, root) = test_vault();
        let fact = fresh("round to 2", "round to 2 places", TYPE_FACTUAL);
        let out = capture_learning_correction_to_vault(&mut vault, &root, &fact).expect("factual");
        assert_eq!(out.repeat_count, 1);
        let pref = fresh("round to 2", "round to 2 places", TYPE_PREFERENCE);
        let out =
            capture_learning_correction_to_vault(&mut vault, &root, &pref).expect("preference");
        assert_eq!(out.repeat_count, 1);
        let fact_again = fresh("round to 2", "round to 2 places", TYPE_FACTUAL);
        let out = capture_learning_correction_to_vault(&mut vault, &root, &fact_again)
            .expect("factual repeat");
        assert_eq!(out.repeat_count, 2);
        assert_eq!(load_learning_corrections_from_vault(&root, &vault).len(), 2);
    }
}
