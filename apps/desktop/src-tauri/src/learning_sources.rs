//! Authorized learning-source registry (Private Learning Engine Phase 1,
//! plan `UNOONE-PRIVATE-LEARNING-PLAN-2026-11-07.md` §4-D / primitive N1; the
//! "Teach UnoOne" round of 2026-11-07).
//!
//! The Knowledge Platform had NO durable notion of "an authorized source":
//! provenance existed only as strings inside each knowledge record, and ingest
//! access was re-derived per call from the coding-task grant store. This
//! registry gives each user-approved source a durable, vault-wrapped record
//! with the two independent availability flags the plan §4-E mandates —
//! retrieval-available and training-eligible are separate consent states, and
//! training NEVER starts true.
//!
//! Storage convention (established): each source is an encrypted vault MEMORY
//! record tagged with a kind string (same pattern as `turn_embedding` and the
//! assistant task records). Updates tombstone the predecessor then write one
//! fresh record; removal tombstones every record carrying the id, so a
//! deletion sticks like chat-thread removal does. Model names appear nowhere
//! here — the registry is model-agnostic by construction (plan §3A-U1);
//! model compatibility decisions belong to the capability registry, not to a
//! source.

use crate::documents;
use unoone_vault_core::{Record, RecordType, Vault};

pub const LEARNING_SOURCE_KIND: &str = "learning_source";
/// Bump on a shape change; the loader accepts older schemas that still parse
/// (same forward-compat rule as `turn_embedding`).
pub const LEARNING_SOURCE_SCHEMA: u32 = 1;

/// The two scopes the plan §4-O lays out. A string field, not an enum wire
/// type, so older records keep loading; `learning_source_new` only writes a
/// known value and the loader skips unknown ones rather than guessing.
pub const WORKSPACE_PERSONAL: &str = "personal";
pub const WORKSPACE_COMPANY: &str = "company";

/// One authorized learning source. `root` is the granted folder or file
/// location as the user supplied it; EVERY ingest-time read still passes the
/// live grant gate (`admit_granted_root` / `admit_relative_path`), so a stale
/// record can never widen access by itself.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LearningSource {
    pub kind: String,
    pub schema: u32,
    /// Stable user-facing id (slug: lowercase letters/digits/`-`/`_`, ≤64).
    pub source_id: String,
    /// Display label, ≤128 chars.
    pub label: String,
    /// Granted folder path as granted (display form, ≤4096).
    pub root: String,
    /// This source may feed retrieval/distillation.
    pub include_in_retrieval: bool,
    /// This source may feed dataset preparation for weight training. Starts
    /// FALSE in every path; only the user's explicit training-consent flow may
    /// set it true (retrieval-available is never implicitly training-eligible
    /// — plan §4-E).
    pub training_eligible: bool,
    /// `personal` or `company` (plan §4-O axis).
    pub workspace: String,
    pub created_at: String,
    pub updated_at: String,
}

/// UTC ISO-8601 now (also used by the consent command to bump updated_at).
pub fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// Validate every field; fixed, honest error word per failure.
pub fn validate_learning_source(src: &LearningSource) -> Result<(), String> {
    if src.kind != LEARNING_SOURCE_KIND || src.schema != LEARNING_SOURCE_SCHEMA {
        return Err("kind/schema mismatch".to_string());
    }
    let id_ok = !src.source_id.is_empty()
        && src.source_id.len() <= 64
        && src
            .source_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !id_ok {
        return Err(
            "source_id must be a lowercase slug of letters, digits, '-' or '_' (≤64)".into(),
        );
    }
    if src.label.trim().is_empty() || src.label.len() > 128 {
        return Err("label must be 1..=128 characters".into());
    }
    let root = src.root.trim();
    if root.is_empty() || root.len() > 4096 || root.contains('\0') {
        return Err("root must be a non-empty granted path without NUL (≤4096)".into());
    }
    if src.workspace != WORKSPACE_PERSONAL && src.workspace != WORKSPACE_COMPANY {
        return Err("workspace must be 'personal' or 'company'".into());
    }
    if src.created_at.trim().is_empty() {
        return Err("created_at must be set".into());
    }
    Ok(())
}

/// Build a fresh source; `include_in_retrieval` defaults true, training
/// eligibility ALWAYS starts false (plan §4-E: separate consent).
pub fn learning_source_new(
    source_id: &str,
    label: &str,
    root: &str,
    workspace: &str,
) -> Result<LearningSource, String> {
    let src = LearningSource {
        kind: LEARNING_SOURCE_KIND.to_string(),
        schema: LEARNING_SOURCE_SCHEMA,
        source_id: source_id.trim().to_lowercase(),
        label: label.trim().to_string(),
        root: root.trim().to_string(),
        include_in_retrieval: true,
        // Separate consent axis — never implicitly true (plan §4-E).
        training_eligible: false,
        workspace: workspace.trim().to_lowercase(),
        created_at: now_iso(),
        updated_at: now_iso(),
    };
    validate_learning_source(&src)?;
    Ok(src)
}

fn write_source_record(vault: &mut Vault, src: &LearningSource) -> Result<String, String> {
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let record_id = rec.record_id.clone();
    let content =
        serde_json::to_vec(src).map_err(|e| format!("Learning source encode failed: {}", e))?;
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Learning source write failed: {}", e))?;
    Ok(record_id)
}

/// Upsert: tombstone every live record already carrying `source_id`, then
/// write one fresh record with the new state. The newest `updated_at` wins
/// on load; the predecessor's bytes stay on disk (append-only honesty).
pub fn upsert_learning_source_to_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    src: &LearningSource,
) -> Result<String, String> {
    validate_learning_source(src)?;
    if vault.vault_root() != vault_root {
        return Err("Learning source vault changed".into());
    }
    let rows = scan_sources(vault_root, vault);
    // Inbox entries and training consent are keyed by slug. A label edit
    // may keep that authority, a different path/workspace must never do so.
    if rows.iter().any(|(_, old)| {
        old.source_id == src.source_id && (old.root != src.root || old.workspace != src.workspace)
    }) {
        return Err(
            "Use a new source id or revoke the old source before changing its root or workspace"
                .into(),
        );
    }
    for (record_id, existing) in rows {
        if existing.source_id == src.source_id {
            vault
                .delete_record(&record_id, "DESKTOP", "learning-source-superseded")
                .map_err(|e| format!("Learning source tombstone failed: {}", e))?;
        }
    }
    write_source_record(vault, src)
}

/// Remove a source: tombstone every record carrying `source_id`. Bytes stay
/// on disk; the loader drops tombstoned records.
pub fn remove_learning_source_from_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    source_id: &str,
) -> Result<usize, String> {
    if vault.vault_root() != vault_root {
        return Err("Learning source vault changed".into());
    }
    let source_id = source_id.trim().to_ascii_lowercase();
    let mut removed = 0;
    for (record_id, existing) in scan_sources(vault_root, vault) {
        if existing.source_id == source_id {
            vault
                .delete_record(&record_id, "DESKTOP", "learning-source-removed")
                .map_err(|e| format!("Learning source remove failed: {}", e))?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Full source revocation (2026-11-14): tombstone the source records AND
/// cascade-remove that source's staged inbox rows in the same honest
/// operation. Before this, `learning_source_remove` left the source's inbox
/// rows live, so a superseded training attempt stayed in the byte-dup pool
/// and blocked honest re-staging of the same material with a
/// "remove the repeat and rebuild" refusal naming the dead source — the cure
/// had to be a manual per-item removal (the 13 Nov accepted-run interruptions).
/// Historical manifests remain visible, but launch must rederive the frozen
/// snapshot from still-eligible rows. This does not erase existing adapters.
pub fn revoke_learning_source_from_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    source_id: &str,
) -> Result<(usize, usize), String> {
    let source_id = source_id.trim().to_ascii_lowercase();
    // Disable authorization first. A cleanup error must not keep the
    // source eligible. Retrying also sweeps rows for an already-absent id.
    let sources_removed = remove_learning_source_from_vault(vault, vault_root, &source_id)?;
    // The inbox management view scans only a prefix of the vault. Never
    // leave a hidden row that can become eligible when the slug is reused.
    let metadata = documents::scan_record_metadata(vault_root);
    let inbox_removed = if metadata.len() <= 8192 {
        crate::learning_inbox::remove_learning_inbox_items_for_source(
            vault, vault_root, &source_id,
        )?
    } else {
        let mut removed = 0;
        for entry in metadata {
            if entry.tombstone || entry.record_type != RecordType::Memory {
                continue;
            }
            let (record, bytes) = vault
                .read_record(&entry.record_id)
                .map_err(|e| format!("Learning inbox cleanup could not verify record: {e}"))?;
            if record.record_id != entry.record_id || record.record_type != RecordType::Memory {
                return Err("Learning inbox record mismatch".into());
            }
            if let Ok(item) =
                serde_json::from_slice::<crate::learning_inbox::LearningInboxItem>(&bytes)
            {
                if item.kind == crate::learning_inbox::LEARNING_INBOX_KIND
                    && item.source_id == source_id
                {
                    vault
                        .delete_record(&entry.record_id, "DESKTOP", "learning-inbox-removed")
                        .map_err(|e| format!("Learning inbox remove failed: {e}"))?;
                    removed += 1;
                }
            }
        }
        removed
    };
    Ok((sources_removed, inbox_removed))
}

/// List the ACTIVE sources, newest-`updated_at`-wins per id, sorted by id.
/// Unreadable, foreign-kind and unknown-workspace records are skipped, never
/// invented.
pub fn load_learning_sources_from_vault(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<LearningSource> {
    // Compare actual instants, not offsets or fractional string widths.
    let mut best: std::collections::HashMap<String, LearningSource> =
        std::collections::HashMap::new();
    for (_, src) in scan_sources(vault_root, vault) {
        if validate_learning_source(&src).is_err() {
            continue;
        }
        let Ok(updated) = chrono::DateTime::parse_from_rfc3339(&src.updated_at) else {
            continue;
        };
        match best.get(&src.source_id) {
            Some(current)
                if chrono::DateTime::parse_from_rfc3339(&current.updated_at)
                    .is_ok_and(|old| old >= updated) => {}
            _ => {
                best.insert(src.source_id.clone(), src);
            }
        }
    }
    let mut out: Vec<LearningSource> = best.into_values().collect();
    out.sort_by(|a, b| a.source_id.cmp(&b.source_id));
    out
}

/// One complete scan over Memory records carrying the `learning_source` kind,
/// EXCLUDING tombstones (so both callers observe only live predecessors).
/// Foreign kinds and unrecognized values are skipped, never invented.
fn scan_sources(vault_root: &std::path::Path, vault: &Vault) -> Vec<(String, LearningSource)> {
    // A global metadata prefix is not a source index: unrelated chat
    // traffic could push a live grant outside the removal scan.
    let mut out = Vec::new();
    for entry in documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone
            || record.record_type != RecordType::Memory
            || record.record_id != entry.record_id
        {
            continue;
        }
        let Ok(src) = serde_json::from_slice::<LearningSource>(&plaintext) else {
            continue;
        };
        if src.kind != LEARNING_SOURCE_KIND
            || (src.workspace != WORKSPACE_PERSONAL && src.workspace != WORKSPACE_COMPANY)
        {
            continue;
        }
        out.push((entry.record_id, src));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault() -> (Vault, tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let vault_root = dir.path().join("UNOONE");
        Vault::create(&vault_root, b"learning-sources-test-pw").expect("create test vault");
        let mut vault = Vault::open(&vault_root).expect("open test vault");
        vault
            .unlock(b"learning-sources-test-pw")
            .expect("unlock test vault");
        (vault, dir, vault_root)
    }

    fn sample(id: &str) -> LearningSource {
        learning_source_new(id, "Company docs", "C:/granted-folder", WORKSPACE_PERSONAL)
            .expect("sample source builds")
    }

    #[test]
    fn source_consent_cannot_follow_a_rebound_slug() {
        let (mut vault, _dir, root) = test_vault();
        let mut original = sample("project");
        original.training_eligible = true;
        upsert_learning_source_to_vault(&mut vault, &root, &original).unwrap();
        let mut replacement = original.clone();
        replacement.root = "C:/other".into();
        assert!(upsert_learning_source_to_vault(&mut vault, &root, &replacement).is_err());
        replacement.root = original.root.clone();
        replacement.workspace = WORKSPACE_COMPANY.into();
        assert!(upsert_learning_source_to_vault(&mut vault, &root, &replacement).is_err());
        assert_eq!(
            load_learning_sources_from_vault(&root, &vault)[0].root,
            original.root
        );
        assert_eq!(
            revoke_learning_source_from_vault(&mut vault, &root, " PROJECT ").unwrap(),
            (1, 0)
        );
        assert!(load_learning_sources_from_vault(&root, &vault).is_empty());
    }

    // Exercise the actual versioned Evidence store, not the source list.
    // Slug revocation is NOT a substitute for rejecting an evidence head.
    #[test]
    fn knowledge_current_search_reopens_cites_and_denies_stale_or_rejected_evidence() {
        use pai_harness_adapter::knowledge_retrieval::{RecallMode, TrustedSource};
        use pai_harness_adapter::knowledge_service::*;
        use sha2::{Digest, Sha256};
        use std::sync::{Arc, Mutex};
        use unoone_capability_contracts::knowledge::KnowledgeKind;
        let digest = |bytes: &[u8]| format!("{:x}", Sha256::digest(bytes));
        let (vault, dir, root) = test_vault();
        let config = KnowledgeServiceConfig {
            scratch: dir.path().join("scratch"),
            excluded_sha256: Default::default(),
            excluded_name_markers: vec![],
        };
        let first = KnowledgeService::new(Arc::new(Mutex::new(Some(vault))), config.clone());
        first
            .initialize(UiInitEvent {
                ui_event_id: format!("{:032x}", 1),
            })
            .unwrap();
        let text = "# Travel notes\n\nThe kestrel gathering begins at noon in Cedar Hall.\n";
        let label = "travel.md";
        let plan = DistillRequest {
            sources: vec![DistillSource::PastedText {
                label: label.into(),
                text: text.into(),
            }],
            budget: DistillBudget {
                max_total_bytes: 1024 * 1024,
                max_candidates: 64,
                deadline_ms: 30_000,
            },
            platform: "windows".into(),
            license: "CC-BY-4.0".into(),
            topics: vec!["travel".into()],
        };
        let request_sha256 = distill_request_sha256(&plan).unwrap();
        let report = first
            .distill(
                plan,
                UiDistillEvent {
                    request_sha256,
                    ui_event_id: format!("{:032x}", 2),
                },
            )
            .unwrap();
        first.rebuild_index().unwrap();
        drop(first);
        let mut reopened = Vault::open(&root).unwrap();
        reopened.unlock(b"learning-sources-test-pw").unwrap();
        let reader = KnowledgeService::new(Arc::new(Mutex::new(Some(reopened))), config);
        let sha = digest(text.as_bytes());
        let trusted = TrustedSource {
            source_id: format!("local:{}", &digest(label.as_bytes())[..16]),
            source_version: sha.clone(),
            source_commit: sha.clone(),
            file_digest: sha.clone(),
        };
        let lookup = |source| {
            reader
                .search(KnowledgeQuery {
                    text: "kestrel gathering".into(),
                    mode: RecallMode::Current,
                    platform: "windows".into(),
                    trusted_source: Some(source),
                    kinds: vec![KnowledgeKind::Evidence],
                    limit: 6,
                })
                .unwrap()
        };
        let view = lookup(trusted.clone());
        assert_eq!(view.index, IndexState::Fresh);
        assert_eq!(view.hits.len(), 1);
        let hit = &view.hits[0];
        assert!(report.evidence.contains(&hit.reference));
        assert_eq!(hit.source.file_digest.as_deref(), Some(sha.as_str()));
        assert!(hit.snippet.contains("Cedar Hall"));
        let mut stale = trusted.clone();
        stale.file_digest = digest(b"replacement");
        assert!(lookup(stale).hits.is_empty());
        reader
            .reject(UiRejectEvent {
                target: hit.reference.clone(),
                reason: "source withdrawn".into(),
                ui_event_id: format!("{:032x}", 3),
            })
            .unwrap();
        reader.rebuild_index().unwrap();
        let denied = lookup(trusted);
        assert_eq!(denied.index, IndexState::Fresh);
        assert!(denied.hits.is_empty());
    }

    #[test]
    fn learning_source_round_trip_through_a_real_vault() {
        let (mut vault, _dir, root) = test_vault();
        let mut src = sample("company-docs");
        upsert_learning_source_to_vault(&mut vault, &root, &src).expect("upsert");
        let loaded = load_learning_sources_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].source_id, "company-docs");
        assert_eq!(loaded[0].root, "C:/granted-folder");
        assert!(loaded[0].include_in_retrieval);
        // THE plan §4-E invariant: training eligibility starts FALSE.
        assert!(!loaded[0].training_eligible);
        // Upsert replaces, never duplicates.
        src.label = "Company docs v2".to_string();
        src.updated_at = now_iso();
        upsert_learning_source_to_vault(&mut vault, &root, &src).expect("upsert v2");
        let loaded = load_learning_sources_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].label, "Company docs v2");
    }

    #[test]
    fn learning_source_remove_tombstones_every_record_and_sticks() {
        let (mut vault, _dir, root) = test_vault();
        // Each upsert tombstones its predecessor, so two upserts of the same
        // id leave exactly ONE live record carrying it.
        let dead = sample("dead-source");
        upsert_learning_source_to_vault(&mut vault, &root, &dead).expect("upsert");
        let mut dead2 = dead.clone();
        dead2.label = "dead v2".to_string();
        dead2.updated_at = now_iso();
        upsert_learning_source_to_vault(&mut vault, &root, &dead2).expect("upsert v2");
        upsert_learning_source_to_vault(&mut vault, &root, &sample("kept-source")).expect("kept");
        // Removal must catch the one LIVE record (the superseded tombstoned
        // predecessor cannot be deleted twice — delete_record on it is a
        // no-op refusal, so removal keeps counting only live hits).
        let removed =
            remove_learning_source_from_vault(&mut vault, &root, "dead-source").expect("remove");
        assert_eq!(removed, 1);
        let loaded = load_learning_sources_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].source_id, "kept-source");
        // Removing an absent id is an honest zero.
        assert_eq!(
            remove_learning_source_from_vault(&mut vault, &root, "never-there").expect("absent"),
            0
        );
    }

    #[test]
    fn revoke_cascades_the_source_rows_and_leaves_other_sources_intact() {
        let (mut vault, _dir, root) = test_vault();
        // A retrieval-enabled source so its rows stage, plus a bystander.
        let mut dead = sample("dead-source");
        dead.include_in_retrieval = true;
        upsert_learning_source_to_vault(&mut vault, &root, &dead).expect("upsert dead");
        let mut kept = sample("kept-source");
        kept.include_in_retrieval = true;
        upsert_learning_source_to_vault(&mut vault, &root, &kept).expect("upsert kept");
        let mut stage = |id: &str, text: &str| {
            crate::learning_inbox::stage_learning_inbox_to_vault(
                &mut vault,
                &root,
                &crate::learning_inbox::learning_inbox_item_new(
                    id,
                    "l",
                    text,
                    "private (owner material, not redistributed)",
                    Vec::new(),
                )
                .expect("item builds"),
                None,
            )
        };
        stage("dead-source", "superseded attempt chunk").expect("stage dead");
        stage("kept-source", "live material chunk").expect("stage kept");
        // Full revocation: the source record AND its staged rows in one op.
        let (sources, inbox) =
            revoke_learning_source_from_vault(&mut vault, &root, "dead-source").expect("revoke");
        assert_eq!((sources, inbox), (1, 1));
        assert_eq!(load_learning_sources_from_vault(&root, &vault).len(), 1);
        let items = crate::learning_inbox::load_learning_inbox_from_vault(&root, &vault);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source_id, "kept-source");
    }

    #[test]
    fn learning_source_validation_and_foreign_kinds_are_dropped() {
        // Unknown workspace value → rejected at build, skipped at load.
        assert!(learning_source_new("x", "x", "C:/x", "team-space").is_err());
        assert!(learning_source_new("Bad Id!", "x", "C:/x", WORKSPACE_PERSONAL).is_err());
        assert!(learning_source_new("x", "", "C:/x", WORKSPACE_PERSONAL).is_err());
        // A foreign Memory record with other content is skipped, not invented.
        let (mut vault, _dir, root) = test_vault();
        let mut foreign = sample("real-source");
        foreign.kind = "assistant_task".to_string();
        let device = "test";
        let rec = Record::new(RecordType::Memory, "DESKTOP", device);
        let bytes = serde_json::to_vec(&foreign).unwrap();
        vault.write_record(rec, &bytes).expect("foreign write");
        upsert_learning_source_to_vault(&mut vault, &root, &sample("real-source")).expect("upsert");
        let loaded = load_learning_sources_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].source_id, "real-source");
    }
}
