//! UnoPack — portable export/import (ADR-001 §portability).
//!
//! A versioned, documented export format that a nontechnical user can read,
//! understand and re-import. Open formats (JSON for records, original text
//! for notes/memory), integrity manifest, and an honest disclosure of what
//! is excluded (credentials, device keys, enterprise data).
//!
//! Integrity is REAL: every content digest is SHA-256 over the canonical
//! JSON of the content and every pack body digest is SHA-256 over the
//! record-digest lines. These detect corruption, not forgery: anyone with
//! the plaintext can recompute both hashes.
//!
//! The export is owner-controlled: it exports what the owner selects.
//! The import is idempotent: records that already exist (matching digest)
//! are skipped with a receipt, not duplicated.
//!
//! Import decisions are checksum comparisons only, never write authorization.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const UNOPACK_SCHEMA_VERSION: u32 = 1;
pub const UNOPACK_FORMAT_VERSION: &str = "1.0";

/// SHA-256 over the canonical JSON of `content` — the record's integrity root.
pub fn content_digest(content: &serde_json::Value) -> String {
    let canonical = serde_json::to_string(content).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(canonical.as_bytes());
    let bytes = h.finalize();
    format!("sha256:{}", hex::encode(bytes))
}

/// The UnoPack manifest — the header of every export.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnopackManifest {
    /// "unoone_power_export"
    pub format: String,
    pub schema_version: u32,
    pub format_version: String,
    /// When the export was created.
    pub created_at: String,
    /// The device that created this export.
    pub origin_device: String,
    /// The total number of records (one row per record).
    pub record_count: u32,
    /// The classification set (never includes "secret" — those are excluded).
    pub classifications: Vec<String>,
    /// The purposes that were exported.
    pub purposes: Vec<String>,
    /// What is NOT in this pack (the honest disclosure).
    pub exclusions: Vec<String>,
    /// SHA-256 over the record-id/digest lines (integrity of the whole pack).
    pub pack_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnopackRecord {
    /// The vault record's kind (chat_memory, knowledge, fabric_object, etc.)
    pub kind: String,
    /// The record's own id (stable — preserved on import).
    pub record_id: String,
    /// The record's created_at and updated_at.
    pub created_at: String,
    pub updated_at: String,
    /// The classification of the content.
    pub classification: String,
    /// The content — open JSON, readable outside UnoOne.
    pub content: serde_json::Value,
    /// SHA-256 over the canonical JSON of the content (computed at export).
    pub content_sha256: String,
    /// The provenance (export time, path, device).
    pub provenance: UnopackProvenance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnopackProvenance {
    pub exported_at: String,
    pub origin_device: String,
    /// The namespace of the export.
    pub namespace: String,
}

/// The full pack (manifest + records).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Unopack {
    pub manifest: UnopackManifest,
    pub records: Vec<UnopackRecord>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UnopackError {
    Disabled,
    Refused(String),
    ImportIntegrity { record_id: String, detail: String },
}

impl std::fmt::Display for UnopackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UnopackError::Disabled => {
                write!(f, "UnoPack operation refused by the caller's policy gate")
            }
            UnopackError::Refused(m) => write!(f, "UnoPack refused: {m}"),
            UnopackError::ImportIntegrity { record_id, detail } => {
                write!(f, "UnoPack integrity check failed on {record_id}: {detail}")
            }
        }
    }
}

/// Verifies a record's content against its digest — used at import so a
/// tampered or corrupted record never enters the vault.
pub fn verify_record_integrity(r: &UnopackRecord) -> Result<(), UnopackError> {
    let actual = content_digest(&r.content);
    if actual != r.content_sha256 {
        return Err(UnopackError::ImportIntegrity {
            record_id: r.record_id.clone(),
            detail: "content digest mismatch".into(),
        });
    }
    Ok(())
}

// v1 covers exactly the ordered id and content-digest lines, not metadata.
fn body_digest(records: &[UnopackRecord]) -> String {
    let mut h = Sha256::new();
    for r in records {
        h.update(r.record_id.as_bytes());
        h.update(b"\n");
        h.update(r.content_sha256.as_bytes());
        h.update(b"\n");
    }
    format!("sha256:{}", hex::encode(h.finalize()))
}

/// Export (pure): builds a Unopack from supplied records. Env-free so tests
/// never race the parallel battery; the command layer wraps the flag.
/// Secrets and credentials are excluded and the caller cannot override that.
pub fn build_unopack_gated(
    enabled: bool,
    records: &[UnopackRecord],
    device: &str,
) -> Result<Unopack, UnopackError> {
    if !enabled {
        return Err(UnopackError::Disabled);
    }
    if records.is_empty() {
        return Err(UnopackError::Refused(
            "no records to export — select at least one record type".into(),
        ));
    }
    // Law: secrets are excluded from every UnoPack.
    let safe: Vec<UnopackRecord> = records
        .iter()
        .filter(|r| r.classification != "secret" && r.classification != "credential")
        .cloned()
        .collect();
    let excluded_count = records.len() - safe.len();
    // Integrity: every record's digest is computed here, never trusted.
    let safe: Vec<UnopackRecord> = safe
        .into_iter()
        .map(|mut r| {
            r.content_sha256 = content_digest(&r.content);
            r
        })
        .collect();
    let mut classifications: Vec<String> = safe.iter().map(|r| r.classification.clone()).collect();
    classifications.sort();
    classifications.dedup();
    let mut purposes: Vec<String> = safe
        .iter()
        .flat_map(|r| match r.content.get("allowed_purposes") {
            Some(p) => {
                let pts: Vec<String> = serde_json::from_value(p.clone()).unwrap_or_default();
                pts
            }
            None => vec!["retrieve".to_owned()],
        })
        .collect();
    purposes.sort();
    purposes.dedup();
    let pack_sha256 = body_digest(&safe);
    let now = crate::learning_dataset::now_iso();
    Ok(Unopack {
        manifest: UnopackManifest {
            format: "unoone_power_export".into(),
            schema_version: UNOPACK_SCHEMA_VERSION,
            format_version: UNOPACK_FORMAT_VERSION.into(),
            created_at: now.clone(),
            origin_device: device.into(),
            record_count: safe.len() as u32,
            classifications,
            purposes,
            exclusions: [
                "credentials, API keys and device keys".to_owned(),
                "enterprise data outside your authorization".to_owned(),
                format!("{excluded_count} secret/credential records excluded"),
            ]
            .to_vec(),
            pack_sha256,
        },
        records: safe,
    })
}

/// Export with the owner GO — LIVE since 2026-11-24 (owner verbatim:
/// 'i told you to mk the tool live'). The staged flag era is over; the
/// pure-gated variant stays for tests.
pub fn build_unopack(records: &[UnopackRecord], device: &str) -> Result<Unopack, UnopackError> {
    build_unopack_gated(true, records, device)
}

/// Import: reads a Unopack's records, verifies pack-internal integrity, and
/// returns the set of import decisions (import/skip). The caller executes
/// the actual vault writes — the module never mutates data without the
/// caller's go-ahead. Idempotent: a digest already in `existing_digests`
/// is a Skip, never a duplicate write.
pub fn verify_import(
    plan: &Unopack,
    existing_digests: &std::collections::BTreeSet<String>,
) -> Result<Vec<ImportDecision>, UnopackError> {
    let manifest = &plan.manifest;
    if manifest.format != "unoone_power_export"
        || manifest.schema_version != UNOPACK_SCHEMA_VERSION
        || manifest.format_version != UNOPACK_FORMAT_VERSION
    {
        return Err(UnopackError::Refused(
            "unsupported UnoPack format or version".into(),
        ));
    }
    if manifest.record_count as usize != plan.records.len()
        || manifest.pack_sha256 != body_digest(&plan.records)
    {
        return Err(UnopackError::Refused(
            "pack count or body digest mismatch".into(),
        ));
    }
    let mut identities = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut decisions = Vec::new();
    for r in &plan.records {
        if r.record_id.is_empty()
            || r.record_id.len() > 128
            || r.record_id.chars().any(char::is_control)
            || r.provenance.namespace != "personal"
            || !matches!(
                r.classification.as_str(),
                "personal" | "sensitive" | "public"
            )
        {
            return Err(UnopackError::Refused(
                "unsupported identity, namespace or classification".into(),
            ));
        }
        verify_record_integrity(r)?;
        let binding = (&r.kind, &r.classification, &r.content_sha256);
        if identities
            .insert(&r.record_id, binding)
            .is_some_and(|old| old != binding)
        {
            return Err(UnopackError::Refused(
                "conflicting records share an identity".into(),
            ));
        }
        if existing_digests.contains(&r.content_sha256) || !seen.insert(&r.content_sha256) {
            decisions.push(ImportDecision::Skip {
                record_id: r.record_id.clone(),
            });
        } else {
            decisions.push(ImportDecision::Import {
                record_id: r.record_id.clone(),
                kind: r.kind.clone(),
                classification: r.classification.clone(),
                content_sha256: r.content_sha256.clone(),
            });
        }
    }
    Ok(decisions)
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ImportDecision {
    /// The record imports (no existing digest matches).
    Import {
        record_id: String,
        kind: String,
        classification: String,
        content_sha256: String,
    },
    /// The record's digest already exists (skip, not duplicate).
    Skip { record_id: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_record(id: &str, kind: &str, classification: &str) -> UnopackRecord {
        UnopackRecord {
            kind: kind.into(),
            record_id: id.into(),
            created_at: "2026-11-24T00:00:00Z".into(),
            updated_at: "2026-11-24T00:00:00Z".into(),
            classification: classification.into(),
            content: serde_json::json!({"text": format!("sample data for {id}")}),
            content_sha256: String::new(), // recomputed at export
            provenance: UnopackProvenance {
                exported_at: "2026-11-24T00:00:00Z".into(),
                origin_device: "DESKTOP".into(),
                namespace: "personal".into(),
            },
        }
    }

    #[test]
    fn content_digest_is_real_sha256() {
        let d1 = content_digest(&serde_json::json!({"a": 1}));
        let d2 = content_digest(&serde_json::json!({"a": 2}));
        let d1_again = content_digest(&serde_json::json!({"a": 1}));
        assert!(d1.starts_with("sha256:"));
        assert_eq!(d1.len(), "sha256:".len() + 64);
        assert_ne!(d1, d2, "different content → different digest");
        assert_eq!(d1, d1_again, "digest is deterministic");
        // Golden: SHA-256 of `{"a":1}` pinned so a crypto regression is loud.
        assert_eq!(
            d1,
            "sha256:015abd7f5cc57a2dd94b7590f04ad8084273905ee33ec5cebeae62276a97f862"
        );
    }

    #[test]
    fn secrets_are_excluded_from_every_pack() {
        let records = vec![
            test_record("r1", "chat", "personal"),
            test_record("r2", "fabric_object", "secret"),
            test_record("r3", "chat", "credential"),
        ];
        let pack = build_unopack_gated(true, &records, "DESKTOP").expect("pack");
        assert_eq!(pack.records.len(), 1, "only the non-secret record survives");
        assert!(pack
            .manifest
            .exclusions
            .iter()
            .any(|e| e.contains("2 secret")));
    }

    #[test]
    fn pack_digest_is_sha256_of_body() {
        let records = vec![test_record("r1", "chat", "personal")];
        let pack = build_unopack_gated(true, &records, "DESKTOP").expect("pack");
        let expected_body = format!("r1\n{}\n", pack.records[0].content_sha256);
        let mut h = Sha256::new();
        h.update(expected_body.as_bytes());
        let expected = format!("sha256:{}", hex::encode(h.finalize()));
        assert_eq!(pack.manifest.pack_sha256, expected);
    }

    #[test]
    fn import_skips_duplicates_and_imports_new() {
        let records = vec![
            test_record("r1", "chat", "personal"),
            test_record("r2", "chat", "personal"),
        ];
        let pack = build_unopack_gated(true, &records, "DESKTOP").expect("pack");
        // only r1's digest already exists (as it would after a prior import)
        let mut existing = std::collections::BTreeSet::new();
        existing.insert(pack.records[0].content_sha256.clone());
        let decisions = verify_import(&pack, &existing).expect("decisions");
        assert_eq!(decisions.len(), 2);
        assert!(
            matches!(&decisions[0], ImportDecision::Skip { record_id } if record_id == "r1"),
            "r1 exists → skip, never a duplicate"
        );
        assert!(
            matches!(&decisions[1], ImportDecision::Import { record_id, .. } if record_id == "r2"),
            "r2 is new → import"
        );
    }

    #[test]
    fn tampered_record_is_refused_at_import() {
        let records = vec![test_record("r1", "chat", "personal")];
        let mut pack = build_unopack_gated(true, &records, "DESKTOP").expect("pack");
        // simulate on-disk corruption: the content was edited after export
        pack.records[0].content = serde_json::json!({"text": "tampered!"});
        let empty = std::collections::BTreeSet::new();
        let res = verify_import(&pack, &empty);
        assert!(
            matches!(res,
            Err(UnopackError::ImportIntegrity { record_id, .. }) if record_id == "r1"),
            "a corrupted record never enters the vault"
        );
    }

    #[test]
    fn ambiguous_or_ineligible_rows_are_refused_even_with_matching_body_hash() {
        let row = test_record("same", "chat_turn", "personal");
        let mut other = row.clone();
        other.content = serde_json::json!({"text":"different"});
        let conflict = build_unopack(&[row.clone(), other], "demo").unwrap();
        assert!(verify_import(&conflict, &Default::default()).is_err());
        let mut pack = build_unopack(&[row], "demo").unwrap();
        pack.records[0].classification = "credential".into();
        assert!(verify_import(&pack, &Default::default()).is_err());
        pack.records[0].classification = "personal".into();
        pack.records[0].provenance.namespace = "tenant".into();
        assert!(verify_import(&pack, &Default::default()).is_err());
        pack.records[0].content_sha256 = format!("{}é", "x".repeat(23));
        assert!(verify_record_integrity(&pack.records[0]).is_err());
    }

    #[test]
    fn flag_off_refuses_the_pack() {
        assert!(matches!(
            build_unopack_gated(false, &[test_record("r1", "c", "personal")], "D"),
            Err(UnopackError::Disabled)
        ));
        assert!(matches!(
            build_unopack_gated(true, &[], "D"),
            Err(UnopackError::Refused(_))
        ));
    }
}
