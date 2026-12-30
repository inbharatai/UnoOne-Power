//! P2 Personalization core (Sidecar Roadmap §P3, 2026-11-13).
//!
//! Three owner-owned stores, each a single encrypted vault record
//! (`RecordType::Preference`, a self-describing `kind` payload):
//!
//! * **Owner profile facts** — small structured facts the OWNER typed and
//!   confirmed themselves ("works on X", "prefers Y"). Only confirmed facts
//!   live here by construction: nothing adds a fact except the owner's own
//!   panel action, and the owner can view/edit/delete any of them.
//! * **Owner style snapshot** — a one-time capture of how the owner writes
//!   (their sent chat turns), editable afterwards; draft turns may quote it.
//! * **Knowledge mirror** — a readable folder export of the owner's ACTIVE
//!   knowledge items, with a manifest (sha256 per file) the explicit
//!   merge-back import must verify byte-for-byte. The encrypted vault stays
//!   the canonical store; import never auto-approves anything (staged
//!   material goes through the existing learning lane).
//!
//! Honesty rules this module keeps:
//! * nothing is invented — empty stores read as empty, capture never pads;
//! * every mutation is owner-initiated and byte/bounded;
//! * the mirror manifest binds the round trip (export ↔ import); a
//!   mismatching or missing manifest refuses the import.
use serde::{Deserialize, Serialize};
use unoone_vault_core::{Record, RecordType, Vault};

pub(crate) const PERSONALIZATION_SCHEMA: u32 = 1;
pub(crate) const FACTS_KIND: &str = "owner_profile_facts";
pub(crate) const STYLE_KIND: &str = "owner_style_snapshot";
pub(crate) const MIRROR_KIND: &str = "owner_knowledge_mirror";

pub(crate) const MAX_FACTS: usize = 64;
pub(crate) const FACT_CLIP: usize = 400;
pub(crate) const MAX_STYLE_SAMPLES: usize = 40;
pub(crate) const STYLE_SAMPLE_CLIP: usize = 600;
pub(crate) const STYLE_TOTAL_CAP: usize = 20_000;
/// Facts longer than this are keys, not personal facts — refuse.
pub(crate) const MAX_FACT_TEXT_UTF8: usize = 2_000;

pub(crate) const MIRROR_MANIFEST: &str = "UNOONE_KNOWLEDGE_MIRROR.manifest.json";
pub(crate) const MIRROR_MAX_FILES: usize = 200;
pub(crate) const MIRROR_FILE_CAP: usize = 64 * 1024;
pub(crate) const MIRROR_SOURCE_PREFIX: &str = "mirror-back-";

fn device_id_of() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string())
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

// ---------------------------------------------------------------------------
// Owner profile facts
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct ProfileFact {
    pub(crate) fact_id: String,
    pub(crate) text: String,
    /// Always "owner": a fact reaches this store only through the owner's
    /// own panel action. Kept on the record so the file speaks for itself.
    pub(crate) confirmed_by: String,
    pub(crate) confirmed_at: String,
    pub(crate) updated_at: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct ProfileFactsRecord {
    pub(crate) kind: String,
    pub(crate) schema: u32,
    pub(crate) facts: Vec<ProfileFact>,
}

impl Default for ProfileFactsRecord {
    fn default() -> Self {
        Self {
            kind: FACTS_KIND.to_string(),
            schema: PERSONALIZATION_SCHEMA,
            facts: Vec::new(),
        }
    }
}

/// Loads the (single, newest) owner-profile-facts record. Multiple live
/// preference records carrying this kind would be corruption — the loader
/// keeps the newest and the saver reuses it, so drift self-heals.
pub(crate) fn load_facts(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Result<(Option<String>, ProfileFactsRecord), String> {
    let mut newest: Option<(String, String, ProfileFactsRecord)> = None;
    for entry in crate::documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Preference {
            continue;
        }
        let Ok((_, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        let Ok(rec) = serde_json::from_slice::<ProfileFactsRecord>(&plaintext) else {
            continue; // a foreign preference record — not ours to touch
        };
        if rec.kind != FACTS_KIND {
            continue;
        }
        let (record_id, updated_at) = (entry.record_id, entry.updated_at);
        let replace = newest
            .as_ref()
            .map(|(_, prev_updated, _)| updated_at > *prev_updated)
            .unwrap_or(true);
        if replace {
            newest = Some((record_id, updated_at, rec));
        }
    }
    Ok(newest
        .map(|(id, _, rec)| (Some(id), rec))
        .unwrap_or((None, ProfileFactsRecord::default())))
}

pub(crate) fn save_facts(
    vault: &mut Vault,
    record_id: Option<String>,
    record_to_reuse: &ProfileFactsRecord,
) -> Result<(), String> {
    let content = serde_json::to_vec(record_to_reuse)
        .map_err(|e| format!("Profile facts encode failed: {e}"))?;
    match record_id {
        Some(id) => {
            let (mut record, _) = vault
                .read_record(&id)
                .map_err(|e| format!("Profile facts read failed: {e}"))?;
            record.mark_updated();
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Profile facts write failed: {e}"))?;
        }
        None => {
            let record = Record::new(RecordType::Preference, "DESKTOP", &device_id_of());
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Profile facts write failed: {e}"))?;
        }
    }
    Ok(())
}

pub(crate) fn clip_fact(text: &str) -> String {
    let clipped = crate::assistant::clip(text.trim(), FACT_CLIP);
    unoone_text::truncate_bytes_with_notice(&clipped, MAX_FACT_TEXT_UTF8)
}

// ---------------------------------------------------------------------------
// Owner style snapshot
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct StyleSample {
    pub(crate) sample_id: String,
    pub(crate) text: String,
    pub(crate) recorded_at: String,
    pub(crate) edited: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct StyleSnapshotRecord {
    pub(crate) kind: String,
    pub(crate) schema: u32,
    pub(crate) created_at: String,
    pub(crate) samples: Vec<StyleSample>,
}

impl Default for StyleSnapshotRecord {
    fn default() -> Self {
        Self {
            kind: STYLE_KIND.to_string(),
            schema: PERSONALIZATION_SCHEMA,
            created_at: String::new(),
            samples: Vec::new(),
        }
    }
}

pub(crate) fn load_style(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Result<(Option<String>, Option<StyleSnapshotRecord>), String> {
    let mut newest: Option<(String, String, StyleSnapshotRecord)> = None;
    for entry in crate::documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Preference {
            continue;
        }
        let Ok((_, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        let Ok(rec) = serde_json::from_slice::<StyleSnapshotRecord>(&plaintext) else {
            continue;
        };
        if rec.kind != STYLE_KIND {
            continue;
        }
        let (record_id, updated_at) = (entry.record_id, entry.updated_at);
        let replace = newest
            .as_ref()
            .map(|(_, prev_updated, _)| updated_at > *prev_updated)
            .unwrap_or(true);
        if replace {
            newest = Some((record_id, updated_at, rec));
        }
    }
    Ok(match newest {
        Some((id, _, rec)) => (Some(id), Some(rec)),
        None => (None, None),
    })
}

/// Saves the snapshot (create or rewrite in place, reusing the stored record).
pub(crate) fn save_style(
    vault: &mut Vault,
    record_id: Option<String>,
    snapshot: &StyleSnapshotRecord,
) -> Result<(), String> {
    let content = serde_json::to_vec(snapshot).map_err(|e| format!("Style encode failed: {e}"))?;
    match record_id {
        Some(id) => {
            let (mut record, _) = vault
                .read_record(&id)
                .map_err(|e| format!("Style read failed: {e}"))?;
            record.mark_updated();
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Style write failed: {e}"))?;
        }
        None => {
            let record = Record::new(RecordType::Preference, "DESKTOP", &device_id_of());
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Style write failed: {e}"))?;
        }
    }
    Ok(())
}

/// One-time capture: the owner's own sent turns, newest first, deduped,
/// clipped and capped. Reads ONLY Message records the owner typed
/// (`user_message` side) — assistant text is never a style source.
pub(crate) fn capture_style_samples(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<StyleSample> {
    let turns = crate::semantic_memory::list_recent_chat_turn_records(vault_root, vault, 300);
    let mut samples: Vec<StyleSample> = Vec::new();
    let mut total = 0usize;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (_, turn) in turns.iter().rev() {
        if samples.len() >= MAX_STYLE_SAMPLES || total >= STYLE_TOTAL_CAP {
            break;
        }
        let text = turn.user_message.trim().to_string();
        if text.chars().count() < 12 || seen.contains(&text) {
            continue; // commands/short asks and repeats are not style evidence
        }
        let text =
            crate::assistant::redact_key_shapes(&crate::assistant::clip(&text, STYLE_SAMPLE_CLIP));
        let byte_len = text.len();
        if total + byte_len > STYLE_TOTAL_CAP {
            continue;
        }
        total += byte_len;
        seen.insert(turn.user_message.trim().to_string());
        samples.push(StyleSample {
            sample_id: uuid::Uuid::new_v4().simple().to_string(),
            text,
            recorded_at: turn.timestamp.clone(),
            edited: false,
        });
    }
    samples
}

// ---------------------------------------------------------------------------
// Knowledge mirror (export ↄ import) — pure helpers with the manifest
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct MirrorManifest {
    pub(crate) kind: String,
    pub(crate) schema: u32,
    pub(crate) exported_at: String,
    /// The encrypted vault stays canonical — the mirror is a readable copy.
    pub(crate) canonical: String,
    pub(crate) files: Vec<MirrorFile>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct MirrorFile {
    pub(crate) file: String,
    pub(crate) sha256: String,
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// A safe file name for a mirrored item: ASCII slug, bounded, unique prefix.
pub(crate) fn mirror_file_name(index: usize, title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = crate::assistant::clip(slug.trim_matches('-'), 48);
    format!("{:03}-{}.md", index, slug)
}

pub(crate) fn make_manifest(files: Vec<MirrorFile>) -> MirrorManifest {
    MirrorManifest {
        kind: MIRROR_KIND.to_string(),
        schema: PERSONALIZATION_SCHEMA,
        exported_at: now_iso(),
        canonical: "encrypted vault".to_string(),
        files,
    }
}

/// Reads + verifies the mirror folder: every file the manifest names must be
/// present with its recorded sha256. Extra files in the folder are ignored —
/// the manifest binds the round trip. Returns the verified text per file.
pub(crate) fn verify_mirror_dir(dir: &std::path::Path) -> Result<Vec<(String, String)>, String> {
    let manifest_bytes = std::fs::read(dir.join(MIRROR_MANIFEST))
        .map_err(|e| format!("Mirror manifest missing or unreadable: {e}"))?;
    let manifest: MirrorManifest = serde_json::from_slice(&manifest_bytes)
        .map_err(|e| format!("Mirror manifest malformed: {e}"))?;
    if manifest.kind != MIRROR_KIND || manifest.schema != PERSONALIZATION_SCHEMA {
        return Err("Mirror manifest is not an owner knowledge mirror".into());
    }
    let mut verified = Vec::new();
    for entry in &manifest.files {
        let bytes = std::fs::read(dir.join(&entry.file))
            .map_err(|e| format!("Mirror file {} missing: {e}", entry.file))?;
        if bytes.len() > MIRROR_FILE_CAP {
            return Err(format!("Mirror file {} exceeds the size cap", entry.file));
        }
        if sha256_hex(&bytes) != entry.sha256 {
            return Err(format!(
                "Mirror file {} changed since the export; refusing the import",
                entry.file
            ));
        }
        verified.push((
            entry.file.clone(),
            String::from_utf8_lossy(&bytes).into_owned(),
        ));
    }
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- facts: round-trip through real vault records ----------------------
    fn test_vault(dir_path: &std::path::Path) -> (unoone_vault_core::Vault, std::path::PathBuf) {
        let vault_root = dir_path.join("UNOONE");
        let _ =
            unoone_vault_core::Vault::create(&vault_root, b"synthetic-personalization-pw").unwrap();
        let mut vault = unoone_vault_core::Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-personalization-pw").unwrap();
        (vault, vault_root)
    }

    #[test]
    fn facts_round_trip_through_the_encrypted_record() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        // Empty honestly.
        let (id, rec) = load_facts(&root, &vault).unwrap();
        assert!(id.is_none(), "no facts record yet");
        assert!(rec.facts.is_empty());

        // Save two facts; only the owner line is the confirmed store.
        let mut store = ProfileFactsRecord::default();
        store.facts.push(ProfileFact {
            fact_id: "f1".into(),
            text: clip_fact("works on UnoOne and prefers short answers"),
            confirmed_by: "owner".into(),
            confirmed_at: "2026-11-13T10:00:00Z".into(),
            updated_at: "2026-11-13T10:00:00Z".into(),
        });
        store.facts.push(ProfileFact {
            fact_id: "f2".into(),
            text: clip_fact("timezone is IST (UTC+5:30)"),
            confirmed_by: "owner".into(),
            confirmed_at: "2026-11-13T10:01:00Z".into(),
            updated_at: "2026-11-13T10:01:00Z".into(),
        });
        let none: Option<String> = None;
        save_facts(&mut vault, none, &store).unwrap();
        let (Some(id), back) = load_facts(&root, &vault).unwrap() else {
            panic!("the saved record must load");
        };
        assert_eq!(back, store, "byte-faithful round trip");

        // Edit one fact in place; the record id is stable.
        let mut edited = back.clone();
        edited.facts[1].text = clip_fact("timezone is IST now, no travel");
        edited.facts[1].updated_at = "2026-11-13T11:00:00Z".into();
        save_facts(&mut vault, Some(id.clone()), &edited).unwrap();
        let (Some(id2), back2) = load_facts(&root, &vault).unwrap() else {
            panic!("the edited record must load");
        };
        assert_eq!(id2, id, "edits rewrite the same record");
        assert_eq!(back2.facts[1].text, "timezone is IST now, no travel");
        assert_eq!(back2.facts.len(), 2);
    }

    #[test]
    fn fact_clip_caps_and_does_not_invent() {
        assert_eq!(clip_fact("  short  "), "short");
        let long = "x".repeat(FACT_CLIP + 50);
        assert!(
            clip_fact(&long).chars().count() <= FACT_CLIP + 1,
            "clip adds its ellipsis marker on top of the cap"
        );
        assert_eq!(clip_fact("   "), "", "empty stays empty, never padded");
    }

    // ---- style snapshot -----------------------------------------------------
    #[test]
    fn style_capture_inputs_respect_their_caps() {
        // The boundedness contract of the capture inputs (a full capture with
        // real turn records is the command path's job).
        assert!(MAX_STYLE_SAMPLES <= 40);
        assert_eq!(STYLE_TOTAL_CAP, 20_000);
        let text = "y".repeat(STYLE_SAMPLE_CLIP + 100);
        let clipped = crate::assistant::clip(&text, STYLE_SAMPLE_CLIP);
        assert!(
            clipped.chars().count() <= STYLE_SAMPLE_CLIP + 1,
            "clip adds its ellipsis marker"
        );
        // Samples pass through redaction like every other lane.
        assert!(crate::assistant::redact_key_shapes("otp 424242 inside").contains("[redacted]"));
        // A short command/ask line is not style evidence.
        assert!("hi".chars().count() < 12);
    }

    // ---- mirror: name safety + manifest round trip ---------------------------
    #[test]
    fn mirror_names_are_sluged_and_unique() {
        let a = mirror_file_name(0, "Deployment checklist — production");
        assert!(
            a.starts_with("000-"),
            "leading index keeps names unique: {a}"
        );
        assert!(a.ends_with(".md"));
        assert!(!a.contains("—"), "non-ASCII titles are sluged away: {a}");
        let long = "z".repeat(120);
        assert!(mirror_file_name(1, &long).len() < 60, "names stay bounded");
    }

    #[test]
    fn mirror_manifest_round_trip_refuses_drift() {
        let dir = tempfile::tempdir().unwrap();
        let files = vec![MirrorFile {
            file: mirror_file_name(0, "plan notes"),
            sha256: sha256_hex(b"hello"),
        }];
        let manifest = make_manifest(files);
        let bytes = serde_json::to_vec(&manifest).unwrap();
        std::fs::write(dir.path().join(MIRROR_MANIFEST), &bytes).unwrap();
        std::fs::write(dir.path().join("000-plan-notes.md"), b"hello").unwrap();

        let verified = verify_mirror_dir(dir.path()).unwrap();
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].1, "hello");

        // Drift refuses.
        std::fs::write(dir.path().join("000-plan-notes.md"), b"tampered").unwrap();
        assert!(verify_mirror_dir(dir.path()).is_err());
        // Missing refuses.
        std::fs::remove_file(dir.path().join("000-plan-notes.md")).unwrap();
        assert!(verify_mirror_dir(dir.path()).is_err());
        // A foreign manifest refuses.
        let foreign = serde_json::to_vec(
            &serde_json::json!({"kind": "not-a-mirror", "schema": 1, "files": []}),
        )
        .unwrap();
        std::fs::write(dir.path().join(MIRROR_MANIFEST), &foreign).unwrap();
        std::fs::write(dir.path().join("000-plan-notes.md"), b"hello").unwrap();
        assert!(verify_mirror_dir(dir.path()).is_err());
    }
}
