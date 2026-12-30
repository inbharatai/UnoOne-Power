//! Learning inbox (Private Learning Engine Phase 1, plan
//! `UNOONE-PRIVATE-LEARNING-PLAN-2026-11-07.md` primitive N2, 2026-11-07).
//!
//! Staged intake for the knowledge lane: material from an AUTHORIZED,
//! retrieval-enabled source lands here first and is never auto-promoted —
//! nothing in this module writes into the knowledge platform's evidence
//! chain. The distiller remains its own explicit, click-run flow; a later
//! promotion step (Phase 2) is the only consumer of these records.
//!
//! What staging guarantees (plan §E/S):
//! - the source must exist in the registry and be retrieval-enabled;
//! - exact byte-duplicates per source are REFUSED (honest error);
//! - near-duplicates are FLAGGED (cosine ≥ `NEAR_DUPLICATE_COSINE`), never
//!   silently dropped — the user decides;
//! - per-source revision tracking by content hash: an item's revision is
//!   1 + the number of DISTINCT prior content hashes of that source (unchanged
//!   content keeps its revision; changed content bumps it);
//! - when the embed leaf is not serving, staging happens with the honest
//!   note `exact-sha-256-only` and NO fabricated similarity claims.
//!
//! Storage convention: encrypted vault MEMORY records tagged with a kind
//! string, newest-`updated_at`-wins per `item_id` — the same pattern as
//! `learning_sources.rs`. No model names anywhere (plan §3A-U1/U2).

use crate::documents;
use crate::learning_sources;
use unoone_vault_core::{Record, RecordType, Vault};

pub const LEARNING_INBOX_KIND: &str = "learning_inbox";
/// Bump on a shape change; the loader accepts older schemas that still parse.
pub const LEARNING_INBOX_SCHEMA: u32 = 1;
/// Every live inbox item is staged; promotion statuses belong to Phase 2.
pub const STATUS_STAGED: &str = "staged";
/// Upper bound for one staged item (the distiller's own run budget is
/// 1 MiB; a single item stays well under it so batched runs always fit).
pub const MAX_ITEM_BYTES: usize = 512 * 1024;
/// Cosines at or above this are flagged near-duplicates (the measured
/// paraphrase band of the embed lane is 0.76–0.88; well above is a dup).
pub const NEAR_DUPLICATE_COSINE: f32 = 0.92;
pub const DUPE_SCAN_EMBEDDING: &str = "embedding-cosine";
pub const DUPE_SCAN_EXACT_ONLY: &str = "exact-sha-256-only (embedder unavailable)";

/// One staged inbox item. `text` holds the captured material itself so the
/// inbox is real content, not a pointer that can rot.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LearningInboxItem {
    pub kind: String,
    pub schema: u32,
    /// Stable id for this staged item (`inb-` + 16 hex chars).
    pub item_id: String,
    /// Registered source this material came from (must exist + be retrieval-
    /// enabled at stage time — the registry stays the gate).
    pub source_id: String,
    pub label: String,
    pub text: String,
    pub content_sha256: String,
    pub byte_len: usize,
    /// 1 + number of DISTINCT prior content hashes of this source.
    pub revision: u32,
    pub license: String,
    pub privacy: String,
    pub topics: Vec<String>,
    /// `staged` until a Phase-2 promotion consumes it.
    pub status: String,
    /// Highest existing item this one is cosinely near (flag only, never a
    /// refusal or a silent drop).
    pub near_duplicate_of: Option<String>,
    pub near_duplicate_cosine: Option<f32>,
    /// Which duplicate scan actually ran.
    pub dupe_scan: String,
    pub captured_at: String,
    pub updated_at: String,
}

/// The optional embedder used by staging (`peek_embed_service` in the
/// command layer; a deterministic fake in tests). Returning `None` means
/// "cannot embed right now" — staging then runs exact-only, honestly.
pub type Embedder<'a> = &'a dyn Fn(&str) -> Option<Vec<f32>>;

/// UTC ISO-8601 now.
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

/// Validate every field; fixed, honest error word per failure.
pub fn validate_learning_inbox_item(item: &LearningInboxItem) -> Result<(), String> {
    if item.kind != LEARNING_INBOX_KIND || item.schema != LEARNING_INBOX_SCHEMA {
        return Err("kind/schema mismatch".to_string());
    }
    if !item.item_id.starts_with("inb-")
        || item.item_id.len() != 20
        || !item.item_id[4..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("item_id must be `inb-` + 16 hex characters".into());
    }
    let source = item.source_id.trim();
    if source.is_empty()
        || source.len() > 64
        || !source
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(
            "source_id must be a lowercase slug of letters, digits, '-' or '_' (≤64)".into(),
        );
    }
    if item.label.trim().is_empty() || item.label.len() > 128 {
        return Err("label must be 1..=128 characters".into());
    }
    let bytes = item.text.as_bytes();
    if bytes.is_empty() {
        return Err("text must be non-empty".into());
    }
    if bytes.len() > MAX_ITEM_BYTES {
        return Err(
            "text exceeds the per-item bound of 512 KiB (split the material into items)".into(),
        );
    }
    if item.content_sha256.len() != 64
        || !item.content_sha256.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("content_sha256 must be 64 hex characters".into());
    }
    if item.byte_len != bytes.len() {
        return Err("byte_len must equal the text byte length".into());
    }
    if item.license.trim().is_empty() || item.license.len() > 256 {
        return Err("license must be 1..=256 characters".into());
    }
    if item.topics.len() > 8
        || item
            .topics
            .iter()
            .any(|t| t.trim().is_empty() || t.len() > 64)
    {
        return Err("at most 8 topics, each 1..=64 characters".into());
    }
    if item.status != STATUS_STAGED {
        return Err(format!("status must be '{}'", STATUS_STAGED));
    }
    if item.captured_at.trim().is_empty() || item.updated_at.trim().is_empty() {
        return Err("captured_at and updated_at must be set".into());
    }
    Ok(())
}

/// Deterministic item id: bound to the content + capture moment
/// (`inb-` + 16 hex, satisfying the validation contract). sha256 chain
/// over per-component digests (the lane's single derivation law — audit
/// 2026-11-08); raw source_id/content can never collide across inputs.
fn new_item_id(source_id: &str, content_sha256: &str, captured_at: &str) -> String {
    format!(
        "inb-{}",
        &hex64(&format!(
            "{}\u{1f}{}\u{1f}{}",
            hex64(source_id),
            hex64(content_sha256),
            captured_at
        ))[..16]
    )
}

/// Build a fresh staged item. `revision` and the duplicate-scan fields are
/// filled by `stage_learning_item`; this constructor stays pure.
pub fn learning_inbox_item_new(
    source_id: &str,
    label: &str,
    text: &str,
    license: &str,
    topics: Vec<String>,
) -> Result<LearningInboxItem, String> {
    let text_norm = text.trim();
    let content_sha256 = hex64(text_norm);
    let captured_at = now_iso();
    let item = LearningInboxItem {
        kind: LEARNING_INBOX_KIND.to_string(),
        schema: LEARNING_INBOX_SCHEMA,
        item_id: new_item_id(source_id, &content_sha256, &captured_at),
        source_id: source_id.trim().to_string(),
        label: label.trim().to_string(),
        text: text_norm.to_string(),
        content_sha256,
        byte_len: text_norm.len(),
        revision: 1,
        license: license.trim().to_string(),
        privacy: "private".to_string(),
        topics,
        status: STATUS_STAGED.to_string(),
        near_duplicate_of: None,
        near_duplicate_cosine: None,
        dupe_scan: DUPE_SCAN_EXACT_ONLY.to_string(),
        captured_at,
        updated_at: now_iso(),
    };
    validate_learning_inbox_item(&item)?;
    Ok(item)
}

/// One bounded scan over Memory records carrying the learning_inbox kind,
/// EXCLUDING tombstones. Foreign kinds are skipped, never invented.
fn scan_items(vault_root: &std::path::Path, vault: &Vault) -> Vec<(String, LearningInboxItem)> {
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
        let Ok(item) = serde_json::from_slice::<LearningInboxItem>(&plaintext) else {
            continue;
        };
        if item.kind != LEARNING_INBOX_KIND {
            continue;
        }
        out.push((entry.record_id, item));
    }
    out
}

/// List ACTIVE items, newest-`updated_at`-wins per id, newest first.
pub fn load_learning_inbox_from_vault(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<LearningInboxItem> {
    let mut best: std::collections::HashMap<String, LearningInboxItem> =
        std::collections::HashMap::new();
    for (_, item) in scan_items(vault_root, vault) {
        match best.get(&item.item_id) {
            Some(current) if current.updated_at >= item.updated_at => {}
            _ => {
                best.insert(item.item_id.clone(), item);
            }
        }
    }
    let mut out: Vec<LearningInboxItem> = best.into_values().collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.item_id.cmp(&b.item_id))
    });
    out
}

/// Tombstone every live record carrying `item_id`. Bytes stay on disk.
pub fn remove_learning_inbox_item_from_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    item_id: &str,
) -> Result<usize, String> {
    let mut removed = 0;
    for (record_id, item) in scan_items(vault_root, vault) {
        if item.item_id == item_id {
            vault
                .delete_record(&record_id, "DESKTOP", "learning-inbox-removed")
                .map_err(|e| format!("Learning inbox remove failed: {}", e))?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Tombstone every live inbox record whose `source_id` matches (source
/// revocation cascade, 2026-11-14). Datasets already built from these rows
/// are unaffected — `learning_dataset_build` copies row content into the
/// dataset record, so a dataset stands as its own self-contained artifact;
/// this only empties the staging pool, which is what makes a superseded
/// attempt's byte-duplicates block honest re-staging.
pub fn remove_learning_inbox_items_for_source(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    source_id: &str,
) -> Result<usize, String> {
    let mut removed = 0;
    for (record_id, item) in scan_items(vault_root, vault) {
        if item.source_id == source_id {
            vault
                .delete_record(&record_id, "DESKTOP", "learning-inbox-removed")
                .map_err(|e| format!("Learning inbox remove failed: {}", e))?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// `stage_learning_inbox_to_vault` outcome: what was written and what was
/// honestly detected.
#[derive(Debug)]
pub struct StagedOutcome {
    pub item: LearningInboxItem,
}

/// Stage one item:
/// 1. the source must exist in the registry and be retrieval-enabled;
/// 2. exact same-bytes duplicates for the SAME source are refused;
/// 3. revision = 1 + distinct prior content hashes of the source;
/// 4. near-duplicate scan via the provided embedder (exact-only when none).
pub fn stage_learning_inbox_to_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    item: &LearningInboxItem,
    embedder: Option<Embedder>,
) -> Result<StagedOutcome, String> {
    validate_learning_inbox_item(item)?;
    // Gate 1: registry-first. An item can never appear for a source that is
    // not registered and retrieval-enabled (plan §S: never ingestion of
    // ungranted/excluded sources).
    let registered = learning_sources::load_learning_sources_from_vault(vault_root, vault);
    let Some(source) = registered.iter().find(|s| s.source_id == item.source_id) else {
        return Err("Unknown learning source (register it in Sources first)".to_string());
    };
    if !source.include_in_retrieval {
        return Err(
            "This source is excluded from retrieval; re-include it before staging material"
                .to_string(),
        );
    }

    let existing = load_learning_inbox_from_vault(vault_root, vault);
    let mine: Vec<&LearningInboxItem> = existing
        .iter()
        .filter(|i| i.source_id == item.source_id)
        .collect();
    // Gate 2: exact byte duplicate per source — refuse, honestly.
    if let Some(dup) = mine
        .iter()
        .find(|i| i.content_sha256 == item.content_sha256)
    {
        return Err(format!(
            "Duplicate of inbox item {} in source {} (identical bytes)",
            dup.item_id, item.source_id
        ));
    }
    // Gate 3: per-source revision by count of DISTINCT content hashes.
    let prior_hashes: std::collections::HashSet<&str> =
        mine.iter().map(|i| i.content_sha256.as_str()).collect();
    let mut staged = item.clone();
    staged.revision = prior_hashes.len() as u32 + 1;

    // Gate 4: near-duplicate scan. With an embedder: compare against every
    // live item (any source — material may repeat across sources too),
    // embedding bare texts as needed. Without one: the honest exact-only
    // note, no similarity claim.
    if let Some(embed) = embedder {
        if let Some(staged_vec) = embed(&staged.text) {
            let mut best: Option<(String, f32)> = None;
            for existing_item in existing.iter() {
                let Some(vector) = embed(&existing_item.text) else {
                    continue;
                };
                let score = crate::semantic_memory::cosine(&staged_vec, &vector);
                let better = !matches!(&best, Some((_, current)) if *current >= score);
                if better {
                    best = Some((existing_item.item_id.clone(), score));
                }
            }
            if let Some((near_id, score)) =
                best.filter(|(_, score)| *score >= NEAR_DUPLICATE_COSINE)
            {
                staged.near_duplicate_of = Some(near_id);
                staged.near_duplicate_cosine = Some(score);
            }
            staged.dupe_scan = DUPE_SCAN_EMBEDDING.to_string();
        }
    }

    write_item_record(vault, &staged)?;
    Ok(StagedOutcome { item: staged })
}

fn write_item_record(vault: &mut Vault, item: &LearningInboxItem) -> Result<(), String> {
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let content =
        serde_json::to_vec(item).map_err(|e| format!("Learning inbox encode failed: {}", e))?;
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Learning inbox write failed: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault() -> (Vault, tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let vault_root = dir.path().join("UNOONE");
        Vault::create(&vault_root, b"learning-inbox-test-pw").expect("create test vault");
        let mut vault = Vault::open(&vault_root).expect("open test vault");
        vault
            .unlock(b"learning-inbox-test-pw")
            .expect("unlock test vault");
        (vault, dir, vault_root)
    }

    /** Register one retrieval-enabled source so staging passes the gate. */
    fn register_source(vault: &mut Vault, root: &std::path::Path, id: &str, retrieval: bool) {
        let mut src = learning_sources::learning_source_new(
            id,
            "Test source",
            "C:/granted",
            learning_sources::WORKSPACE_PERSONAL,
        )
        .expect("source builds");
        src.include_in_retrieval = retrieval;
        learning_sources::upsert_learning_source_to_vault(vault, root, &src)
            .expect("source upsert");
    }

    fn fresh(id: &str, text: &str) -> LearningInboxItem {
        learning_inbox_item_new(id, "Test label", text, "private", Vec::new()).expect("item builds")
    }

    /** Deterministic 2-dim bag embedder for near-dup tests. */
    fn bag_embed() -> impl Fn(&str) -> Option<Vec<f32>> {
        |text: &str| {
            let count = |needle: &str| text.to_lowercase().matches(needle).count() as f32;
            let v = vec![count("kelvin"), count("celsius")];
            if v.iter().all(|c| *c == 0.0) {
                None
            } else {
                Some(v)
            }
        }
    }

    #[test]
    fn round_trip_revision_and_exact_duplicate_refusal() {
        let (mut vault, _dir, root) = test_vault();
        register_source(&mut vault, &root, "docs", true);
        let first = fresh("docs", "Kelvin: add 273.15.");
        let out = stage_learning_inbox_to_vault(&mut vault, &root, &first, None).expect("stage");
        assert_eq!(out.item.revision, 1);
        assert_eq!(
            out.item.dupe_scan, DUPE_SCAN_EXACT_ONLY,
            "no embedder = an honest exact-only note"
        );
        assert_eq!(out.item.near_duplicate_of, None);
        // Same bytes again → refused, never silently deduplicated.
        let again = fresh("docs", "Kelvin: add 273.15.");
        let err = stage_learning_inbox_to_vault(&mut vault, &root, &again, None)
            .expect_err("duplicate refused");
        assert!(err.contains("Duplicate of inbox item"), "{}", err);
        // Changed content bumps the revision; unchanged elsewhere keeps it.
        let second = fresh("docs", "Kelvin: subtract 273.15.");
        let out =
            stage_learning_inbox_to_vault(&mut vault, &root, &second, None).expect("stage v2");
        assert_eq!(out.item.revision, 2);
        // Loading: both items are live, newest first.
        let items = load_learning_inbox_from_vault(&root, &vault);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].content_sha256, out.item.content_sha256);
    }

    #[test]
    fn staging_requires_a_registered_and_retrieval_enabled_source() {
        let (mut vault, _dir, root) = test_vault();
        let item = fresh("no-such-source", "text");
        let err = stage_learning_inbox_to_vault(&mut vault, &root, &item, None)
            .expect_err("unknown source");
        assert!(err.contains("Unknown learning source"), "{}", err);
        register_source(&mut vault, &root, "excluded-src", false);
        let item = fresh("excluded-src", "text");
        let err = stage_learning_inbox_to_vault(&mut vault, &root, &item, None)
            .expect_err("excluded-from-retrieval source");
        assert!(err.contains("excluded from retrieval"), "{}", err);
    }

    #[test]
    fn near_duplicate_flagged_never_dropped_and_vector_reuse_is_honest() {
        let (mut vault, _dir, root) = test_vault();
        register_source(&mut vault, &root, "docs", true);
        let embedder = bag_embed();
        let first = fresh("docs", "kelvin offset");
        let _ = stage_learning_inbox_to_vault(&mut vault, &root, &first, Some(&embedder))
            .expect("stage");
        let near = fresh("docs", "kelvin offset kelvin offset");
        let out = stage_learning_inbox_to_vault(&mut vault, &root, &near, Some(&embedder))
            .expect("near-dup stages");
        let first_id = load_learning_inbox_from_vault(&root, &vault)
            .iter()
            .find(|i| i.text == "kelvin offset")
            .expect("first item")
            .item_id
            .clone();
        assert_eq!(
            out.item.near_duplicate_of.as_deref(),
            Some(first_id.as_str()),
            "flagged, not dropped"
        );
        assert!(out.item.near_duplicate_cosine.unwrap() >= NEAR_DUPLICATE_COSINE);
        assert_eq!(out.item.dupe_scan, DUPE_SCAN_EMBEDDING);
        // Unrelated material stays clean.
        let clean = fresh("docs", "celsius scale notes");
        let out = stage_learning_inbox_to_vault(&mut vault, &root, &clean, Some(&embedder))
            .expect("clean");
        assert_eq!(out.item.near_duplicate_of, None);
        // An embedder that cannot embed keeps the honest exact-only path.
        let none: Option<Embedder> = None;
        let bare = fresh("docs", "no embedder material");
        let out =
            stage_learning_inbox_to_vault(&mut vault, &root, &bare, none).expect("exact-only");
        assert_eq!(out.item.dupe_scan, DUPE_SCAN_EXACT_ONLY);
        assert_eq!(out.item.near_duplicate_of, None);
    }

    #[test]
    fn remove_tombstones_every_record_and_absent_id_is_an_honest_zero() {
        let (mut vault, _dir, root) = test_vault();
        register_source(&mut vault, &root, "docs", true);
        let a = fresh("docs", "first material");
        let staged = stage_learning_inbox_to_vault(&mut vault, &root, &a, None).expect("stage");
        assert_eq!(
            remove_learning_inbox_item_from_vault(&mut vault, &root, &staged.item.item_id)
                .expect("remove"),
            1
        );
        assert!(load_learning_inbox_from_vault(&root, &vault).is_empty());
        // Removal sticks: a same-content re-stage is allowed after removal.
        let b = fresh("docs", "first material");
        stage_learning_inbox_to_vault(&mut vault, &root, &b, None).expect("re-stage after removal");
        assert_eq!(
            remove_learning_inbox_item_from_vault(&mut vault, &root, "inb-neverexisted000000")
                .expect("absent"),
            0
        );
    }

    #[test]
    fn for_source_cascade_removes_only_that_source_and_unblocks_restaging() {
        let (mut vault, _dir, root) = test_vault();
        register_source(&mut vault, &root, "docs", true);
        register_source(&mut vault, &root, "other", true);
        stage_learning_inbox_to_vault(
            &mut vault,
            &root,
            &fresh("docs", "dead attempt chunk one"),
            None,
        )
        .expect("stage docs 1");
        stage_learning_inbox_to_vault(
            &mut vault,
            &root,
            &fresh("docs", "dead attempt chunk two"),
            None,
        )
        .expect("stage docs 2");
        stage_learning_inbox_to_vault(&mut vault, &root, &fresh("other", "live material"), None)
            .expect("stage other");
        assert_eq!(
            remove_learning_inbox_items_for_source(&mut vault, &root, "no-such-source")
                .expect("absent source"),
            0,
            "an unknown source is an honest zero"
        );
        assert_eq!(
            remove_learning_inbox_items_for_source(&mut vault, &root, "docs").expect("cascade"),
            2,
            "both superseded-attempt rows removed"
        );
        let remaining = load_learning_inbox_from_vault(&root, &vault);
        assert_eq!(
            remaining.len(),
            1,
            "the other source's rows survive the cascade"
        );
        assert_eq!(remaining[0].source_id, "other");
        // The point of the cascade: the removed source's bytes re-stage
        // honestly instead of a byte-duplicate block against dead rows.
        stage_learning_inbox_to_vault(
            &mut vault,
            &root,
            &fresh("docs", "dead attempt chunk one"),
            None,
        )
        .expect("re-stage into the emptied pool");
    }

    #[test]
    fn validation_bounds_and_foreign_kinds_are_dropped() {
        assert!(learning_inbox_item_new("docs", "", "x", "private", Vec::new()).is_err());
        assert!(learning_inbox_item_new("Bad Id!", "l", "x", "private", Vec::new()).is_err());
        let big = "x".repeat(MAX_ITEM_BYTES + 1);
        assert!(learning_inbox_item_new("docs", "l", &big, "private", Vec::new()).is_err());
        let mut over_topics = fresh("docs", "text");
        over_topics.topics = (0..9).map(|i| format!("t{}", i)).collect();
        assert!(validate_learning_inbox_item(&over_topics).is_err());
        let mut bad_len = fresh("docs", "text");
        bad_len.byte_len += 1;
        assert!(validate_learning_inbox_item(&bad_len).is_err());
        // A foreign Memory record with other content is skipped, not invented.
        let (mut vault, _dir, root) = test_vault();
        register_source(&mut vault, &root, "docs", true);
        let mut foreign = fresh("docs", "foreign text");
        foreign.kind = "assistant_task".to_string();
        let rec = Record::new(RecordType::Memory, "DESKTOP", "test");
        let bytes = serde_json::to_vec(&foreign).unwrap();
        vault.write_record(rec, &bytes).expect("foreign write");
        stage_learning_inbox_to_vault(&mut vault, &root, &fresh("docs", "real text"), None)
            .expect("stage");
        let loaded = load_learning_inbox_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].text, "real text");
    }
}
