//! Data Fabric catalog — ADR-UNOONE-001 v1 slice (Power, default OFF).
//!
//! Law A (one authority): the catalog rides `unoone-vault-core` records —
//! a `fabric_object` is a kind-tagged Memory record whose decrypted content
//! is the typed envelope below. No second database, no new crypto, no extra
//! key system. Derived indexes stay derived; everything else stays as-is.
//!
//! Purpose separation (Law C): `allowed_purposes` is explicit and distinct —
//! a synced or connected object NEVER implies "train" or "export"; grants
//! flip only through `purpose_grant`. Secrets (classification "secret") are
//! refused as fabric objects entirely (they live only in the vault's own
//! protected lanes).
//!
//! Deletion is REAL per Law D: `Vault::delete_record` overwrites the object
//! file with a tombstone (existing deletion semantics) and this module
//! returns the disclosure list of derived surface the caller must invalidate.
//!
//! Gating: every entrypoint re-checks `data_fabric_enabled()` (env
//! `UNOONE_DATA_FABRIC=1`); the module stays inert in production until the
//! owner's flag GO.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use unoone_vault_core::{Record, RecordType, Vault};

pub const FABRIC_OBJECT_KIND: &str = "learning_fabric_object";
/// The one classification the fabric refuses outright.
pub const CLASSIFICATION_SECRET: &str = "secret";
// P2 command layer consumes these (gated flag, default OFF); the spine keeps
// them validated+tested so the layer lands on proven names.
#[allow(dead_code)]
pub const PURPOSE_RETRIEVE: &str = "retrieve";
#[allow(dead_code)]
pub const PURPOSE_TRAIN: &str = "train";
#[allow(dead_code)]
pub const PURPOSE_SYNC: &str = "sync";
#[allow(dead_code)]
pub const PURPOSE_EXPORT: &str = "export";
/// Purposes that may exist on an envelope (v1 sets; the grant command flips membership).
pub const KNOWN_PURPOSES: &[&str] = &[
    PURPOSE_RETRIEVE,
    PURPOSE_TRAIN,
    PURPOSE_SYNC,
    PURPOSE_EXPORT,
];

pub fn data_fabric_enabled() -> bool {
    std::env::var("UNOONE_DATA_FABRIC").ok().as_deref() == Some("1")
}

/// Law B (universal typed records): the envelope. Every field serde-default
/// so additive evolution keeps old vault records readable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FabricObject {
    pub schema_version: u32,
    /// Mirrors the carrying vault Record::record_id (one authority for IDs).
    /// Vault law: a lowercase UUID v4 — the vault refuses any other shape.
    pub object_id: String,
    /// "personal" (v1); enterprise namespaces arrive with tenant governance.
    pub namespace: String,
    /// Origin device (Power today; paired phones later).
    pub owner_device_id: String,
    /// source | memory_ref | artifact_ref | dataset_ref | task_ref
    pub object_kind: String,
    /// URI/path/connector id — a POINTER, never copied secret bytes.
    pub origin_ref: String,
    pub source_revision: String,
    /// The carrying vault record that holds the actual content (encrypted).
    pub content_record_id: String,
    /// Tenant-scoped keyed digest — never raw content equality across owners.
    pub fingerprint: Option<String>,
    /// public | personal | sensitive | secret (secret refused at put).
    pub classification: String,
    /// Distinct purposes; default [retrieve] — never implied by existence.
    pub allowed_purposes: BTreeSet<String>,
    /// source → derived lineage chain (record ids of extraction/index/memory).
    pub lineage: Vec<String>,
    pub lifecycle: String, // active | archived | tombstoned
    pub created_at: String,
    pub updated_at: String,
}

/// Law D: the deletion disclosure the caller must act on.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeleteDisclosure {
    pub object_id: String,
    pub lineage_invalidated: Vec<String>,
    /// Honest limits (per Law D): what this action does NOT erase.
    pub disclosure: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FabricError {
    Refused(String),
    NotFound,
    PurposeNotGranted { purpose: String },
    Disabled,
}

impl std::fmt::Display for FabricError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FabricError::Refused(m) => write!(f, "fabric refused: {m}"),
            FabricError::NotFound => write!(f, "fabric object not found"),
            FabricError::PurposeNotGranted { purpose } => write!(
                f,
                "purpose '{purpose}' is not granted on this object — a synced or connected object never implies other uses"
            ),
            FabricError::Disabled => write!(f, "the data fabric flag is off (UNOONE_DATA_FABRIC)"),
        }
    }
}

/// Pure core: `enabled` is passed by the caller; the env check composes it.
pub fn validate_envelope_gated(obj: &FabricObject, enabled: bool) -> Result<(), FabricError> {
    if !enabled {
        return Err(FabricError::Disabled);
    }
    if obj.schema_version != 1 {
        return Err(FabricError::Refused(format!(
            "unsupported schema_version {}",
            obj.schema_version
        )));
    }
    if unoone_vault_core::vault::validate_record_id(&obj.object_id).is_err() {
        return Err(FabricError::Refused(
            "A canonical object_id is required".into(),
        ));
    }
    if obj.namespace != "personal" {
        return Err(FabricError::Refused(format!(
            "namespace '{}' is not supported in v1 (personal only; enterprise arrives with tenant governance)",
            obj.namespace
        )));
    }
    if !matches!(
        obj.object_kind.as_str(),
        "source" | "memory_ref" | "artifact_ref" | "dataset_ref" | "task_ref"
    ) {
        return Err(FabricError::Refused(format!(
            "object_kind '{}' is not a fabric kind",
            obj.object_kind
        )));
    }
    if obj.content_record_id.trim().is_empty() {
        return Err(FabricError::Refused(
            "content_record_id (the encrypted carrying record) is required — the fabric never stores raw content".into(),
        ));
    }
    if obj.classification == CLASSIFICATION_SECRET {
        return Err(FabricError::Refused(
            "classification 'secret' is refused entirely: secrets live only in the vault's protected lanes and never become fabric objects".into(),
        ));
    }
    if !matches!(
        obj.classification.as_str(),
        "public" | "personal" | "sensitive"
    ) || !matches!(obj.lifecycle.as_str(), "active" | "archived")
    {
        return Err(FabricError::Refused(
            "Unsupported classification or lifecycle".into(),
        ));
    }
    if obj.allowed_purposes.is_empty() {
        return Err(FabricError::Refused(
            "at least one purpose is required (existence never implies uses)".into(),
        ));
    }
    for p in &obj.allowed_purposes {
        if !KNOWN_PURPOSES.contains(&p.as_str()) {
            return Err(FabricError::Refused(format!("unknown purpose '{p}'")));
        }
    }
    if obj.origin_ref.trim().is_empty() {
        return Err(FabricError::Refused(
            "origin_ref (source pointer) is required".into(),
        ));
    }
    Ok(())
}

/// Law C gate: the authorization check every consumer path must call.
pub fn purpose_check(obj: &FabricObject, purpose: &str) -> Result<(), FabricError> {
    if obj.lifecycle == "tombstoned" {
        return Err(FabricError::NotFound);
    }
    if obj.allowed_purposes.contains(purpose) {
        Ok(())
    } else {
        Err(FabricError::PurposeNotGranted {
            purpose: purpose.to_owned(),
        })
    }
}

/// Law D: the honest disclosure over what the caller must invalidate.
pub fn delete_disclosure(obj: &FabricObject, lineage_dependents: Vec<String>) -> DeleteDisclosure {
    DeleteDisclosure {
        object_id: obj.object_id.clone(),
        lineage_invalidated: lineage_dependents,
        disclosure: vec![
            "the envelope record is tombstoned in the vault (existing deletion semantics)".to_owned(),
            "derived indexes for its content refs must be rebuilt by the caller (embeddings/FTS are derived, never canonical)".to_owned(),
            "offline replicas on other devices keep their copies until they sync the tombstone — disclosed, not hidden".to_owned(),
            "trained adapters derived from approved training snapshots are NOT machine-unlearned — recorded, never claimed".to_owned(),
        ],
    }
}

// ---------------------------------------------------------------- bridge
// The bridge: connected sources (already tracked by the learning_sources
// register) become governed fabric envelopes with their classification,
// purposes and provenance set per the source's own consent state. This is
// the POPULATE path — without it the Data Controls page is empty even when
// the user has real connected data. The bridge never invents data: it wraps
// what already exists in the vault's learning_sources + knowledge stores.

pub const BRIDGE_KIND: &str = "source";

/// Stable lowercase UUID-shaped vault key. Hash the full seed consistently
/// across devices and Rust versions; retain the desktop v4/variant bit layout.
pub fn deterministic_uuid(seed: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(seed.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[..16]);
    out[6] = (out[6] & 0x0F) | 0x40; // version 4
    out[8] = (out[8] & 0x3F) | 0x80; // variant RFC 4122
    format!("{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        out[0],out[1],out[2],out[3],out[4],out[5],out[6],out[7],
        out[8],out[9],out[10],out[11],out[12],out[13],out[14],out[15])
}

/// Wrap a learning source as a governed fabric envelope. The purposes derive
/// from the source's own consent state: retrieve always granted (the source
/// was connected for use); train only when training_eligible is true
/// (the owner flipped it through the exact-sentence consent law).
pub fn bridge_source(
    source_id: &str,
    _label: &str,
    root: &str,
    training_eligible: bool,
) -> FabricObject {
    let mut purposes = BTreeSet::new();
    purposes.insert(PURPOSE_RETRIEVE.to_owned());
    if training_eligible {
        purposes.insert(PURPOSE_TRAIN.to_owned());
    }
    FabricObject {
        schema_version: 1,
        object_id: deterministic_uuid(&format!("bridge:{source_id}")),
        namespace: "personal".into(),
        owner_device_id: hostname_dev(),
        object_kind: BRIDGE_KIND.into(),
        origin_ref: root.into(),
        source_revision: "current".into(),
        content_record_id: source_id.into(),
        fingerprint: Some(format!("lf:{}", source_id)),
        classification: "personal".into(),
        allowed_purposes: purposes,
        lineage: vec![source_id.into()],
        lifecycle: "active".into(),
        created_at: crate::learning_dataset::now_iso(),
        updated_at: crate::learning_dataset::now_iso(),
    }
}

pub fn hostname_dev() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string())
}

// Never use a missing or unauthenticated envelope as permission to overwrite
// an unrelated record. A prior tombstone also occupies the UUID.
pub(crate) fn occupied(vault: &Vault, id: &str) -> Result<bool, FabricError> {
    unoone_vault_core::vault::validate_record_id(id)
        .map_err(|_| FabricError::Refused("Invalid fabric identity".into()))?;
    let path = vault
        .vault_root()
        .join("VAULT/records")
        .join(format!("{id}.enc.json"));
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(FabricError::Refused(
            "Existing record unavailable; no write".into(),
        )),
    }
}

/// The populate path: sync the learning sources into the fabric envelope store
/// (idempotent — puts are overwrite-safe). Returns the number of envelopes
/// synced. Called by the Data Controls page on load (the governance surface
/// reflects reality, not manual bookkeeping).
#[cfg(test)]
#[allow(dead_code)]
pub fn bridge_populate_from_sources(vault: &mut Vault) -> Result<usize, FabricError> {
    bridge_populate_checked(vault, |_| true)
}

pub(crate) fn bridge_populate_checked(
    vault: &mut Vault,
    current: impl Fn(&Vault) -> bool,
) -> Result<usize, FabricError> {
    let check = |v: &Vault| {
        if current(v) && data_fabric_enabled() {
            Ok(())
        } else {
            Err(FabricError::Refused(
                "Refresh stopped. Session or Fabric changed; inspect the current list.".into(),
            ))
        }
    };
    check(vault)?;
    if !data_fabric_enabled() {
        return Err(FabricError::Disabled);
    }
    if occupied(vault, "00000000-0000-4000-8000-000000000000")? {
        return Err(FabricError::Refused("Legacy shared source ID present. Preserve a backup and reconcile affected sources before refresh.".into()));
    }
    let sources =
        crate::learning_sources::load_learning_sources_from_vault(vault.vault_root(), vault);
    let mut count = 0;
    for s in sources.iter() {
        // V1 cannot represent company scope. Never relabel it as personal.
        if s.workspace != "personal" {
            continue;
        }
        let mut obj = bridge_source(&s.source_id, &s.label, &s.root, s.training_eligible);
        if !s.include_in_retrieval {
            obj.allowed_purposes.remove(PURPOSE_RETRIEVE);
        }
        if occupied(vault, &obj.object_id)? {
            // A previously removed reference remains occupied. Skip it, never
            // recreate it or let it starve unrelated sources on every refresh.
            // An unreadable/corrupt record still fails closed in load_envelope.
            if matches!(
                vault.read_record(&obj.object_id),
                Err(unoone_vault_core::VaultError::NotPermitted(_))
            ) {
                continue;
            }
            let old = load_envelope_gated(vault, &obj.object_id, true)?;
            if old.origin_ref != obj.origin_ref
                || old.content_record_id != obj.content_record_id
                || old.object_kind != BRIDGE_KIND
            {
                return Err(FabricError::Refused(
                    "Source binding changed; explicit review required".into(),
                ));
            }
            // Refresh is not a new grant. Intersect existing retrieve/train
            // authority with the source; preserve independent owner choices.
            let mut narrowed = old.clone();
            narrowed.allowed_purposes.retain(|p| {
                !matches!(p.as_str(), PURPOSE_RETRIEVE | PURPOSE_TRAIN)
                    || obj.allowed_purposes.contains(p)
            });
            if narrowed.allowed_purposes == old.allowed_purposes {
                count += 1;
                continue;
            }
            narrowed.updated_at = crate::learning_dataset::now_iso();
            obj = narrowed;
            if obj.allowed_purposes.is_empty() {
                check(vault)?;
                delete_envelope_gated(vault, &obj.object_id, &obj.owner_device_id, true)?;
                continue;
            }
        }
        if obj.allowed_purposes.is_empty() {
            continue;
        }
        check(vault)?;
        put_envelope_gated(vault, &obj, &obj.owner_device_id, true)?;
        count += 1;
    }
    check(vault)?;
    Ok(count)
}

// ---------------------------------------------------------------- store path

/// Write one fabric object as a kind-tagged Memory record through the
/// existing vault (the ONE authority). Validates fully before any write.
pub fn put_envelope(
    vault: &mut Vault,
    obj: &FabricObject,
    device_id: &str,
) -> Result<(), FabricError> {
    put_envelope_gated(vault, obj, device_id, data_fabric_enabled())
}

pub fn put_envelope_gated(
    vault: &mut Vault,
    obj: &FabricObject,
    device_id: &str,
    enabled: bool,
) -> Result<(), FabricError> {
    if !enabled {
        return Err(FabricError::Disabled);
    }
    validate_envelope_gated(obj, enabled)?;
    if occupied(vault, &obj.object_id)? {
        let old = load_envelope_gated(vault, &obj.object_id, enabled)?;
        if old.content_record_id != obj.content_record_id
            || old.object_kind != obj.object_kind
            || old.namespace != obj.namespace
            || old.origin_ref != obj.origin_ref
        {
            return Err(FabricError::Refused(
                "Existing fabric identity belongs to another binding".into(),
            ));
        }
    }
    // The object rides a Memory-type record; the kind string rides INSIDE the
    // envelope (same law as every learning_* kind-tagged record).
    let mut record = Record::new(RecordType::Memory, "DESKTOP", device_id);
    record.record_id = obj.object_id.clone();
    let wrapped = serde_json::json!({
        "kind": FABRIC_OBJECT_KIND,
        "object": obj,
    });
    let content = serde_json::to_vec(&wrapped)
        .map_err(|e| FabricError::Refused(format!("envelope encode failed: {e}")))?;
    vault
        .write_record(record, &content)
        .map_err(|e| FabricError::Refused(format!("vault write failed: {e}")))?;
    Ok(())
}

/// Load the envelope behind its record id, if that record is a fabric object.
pub fn load_envelope(vault: &Vault, record_id: &str) -> Result<FabricObject, FabricError> {
    load_envelope_gated(vault, record_id, data_fabric_enabled())
}

pub fn load_envelope_gated(
    vault: &Vault,
    record_id: &str,
    enabled: bool,
) -> Result<FabricObject, FabricError> {
    if !enabled {
        return Err(FabricError::Disabled);
    }
    let (record, content) = vault
        .read_record(record_id)
        .map_err(|_| FabricError::NotFound)?;
    if record.tombstone || record.record_type != RecordType::Memory || record.record_id != record_id
    {
        return Err(FabricError::NotFound);
    }
    let wrapped: serde_json::Value = serde_json::from_slice(&content)
        .map_err(|e| FabricError::Refused(format!("envelope decode failed: {e}")))?;
    if wrapped.get("kind").and_then(|k| k.as_str()) != Some(FABRIC_OBJECT_KIND) {
        return Err(FabricError::NotFound);
    }
    let obj: FabricObject =
        serde_json::from_value(wrapped.get("object").cloned().ok_or_else(|| {
            FabricError::Refused("fabric record missing its object envelope".into())
        })?)
        .map_err(|e| FabricError::Refused(format!("envelope decode failed: {e}")))?;
    if obj.schema_version != 1 || obj.object_id != record_id {
        return Err(FabricError::Refused("envelope identity mismatch".into()));
    }
    validate_envelope_gated(&obj, enabled)?;
    Ok(obj)
}

/// List every fabric object the vault holds — using the SAME scan pattern as
/// learning_job/training_job (scan_record_metadata on the vault files, decrypt
/// by record_id, filter by kind). The universal governance-surface read.
pub fn list_envelopes(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Result<Vec<FabricObject>, FabricError> {
    list_envelopes_gated(vault_root, vault, data_fabric_enabled())
}

pub fn list_envelopes_gated(
    vault_root: &std::path::Path,
    vault: &Vault,
    enabled: bool,
) -> Result<Vec<FabricObject>, FabricError> {
    if !enabled {
        return Err(FabricError::Disabled);
    }
    let mut found = Vec::new();
    for entry in crate::documents::scan_record_metadata(vault_root)
        .into_iter()
        .take(16_000)
    {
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
        let Ok(wrapped) = serde_json::from_slice::<serde_json::Value>(&plaintext) else {
            continue;
        };
        if wrapped.get("kind").and_then(|k| k.as_str()) != Some(FABRIC_OBJECT_KIND) {
            continue;
        }
        let Ok(obj) = serde_json::from_value::<FabricObject>(
            wrapped
                .get("object")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        ) else {
            continue;
        };
        if obj.object_id == record.record_id && validate_envelope_gated(&obj, enabled).is_ok() {
            found.push(obj);
        }
    }
    found.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.object_id.cmp(&b.object_id))
    });
    Ok(found)
}

/// Law D tombstone through the vault's own deletion (overwrites the file with
/// a `DeletionTombstone` record — existing cross-platform semantics), then
/// the honest disclosure over what the caller still must invalidate.
pub fn delete_envelope(
    vault: &mut Vault,
    record_id: &str,
    device_id: &str,
) -> Result<DeleteDisclosure, FabricError> {
    delete_envelope_gated(vault, record_id, device_id, data_fabric_enabled())
}

pub fn delete_envelope_gated(
    vault: &mut Vault,
    record_id: &str,
    device_id: &str,
    enabled: bool,
) -> Result<DeleteDisclosure, FabricError> {
    if !enabled {
        return Err(FabricError::Disabled);
    }
    let obj = load_envelope_gated(vault, record_id, enabled)?;
    vault
        .delete_record(record_id, "DESKTOP", device_id)
        .map_err(|e| FabricError::Refused(format!("tombstone failed: {e}")))?;
    Ok(delete_disclosure(&obj, obj.lineage.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope() -> FabricObject {
        FabricObject {
            schema_version: 1,
            // Vault law: record ids are lowercase UUID v4 (the command layer
            // mints them; the vault refuses anything else).
            object_id: "7f5a2e1c-3d8b-4c6a-9e21-b4f0d5a7c812".into(),
            namespace: "personal".into(),
            owner_device_id: "DESKTOP".into(),
            object_kind: "memory_ref".into(),
            origin_ref: "appdata://note-1".into(),
            source_revision: "r1".into(),
            content_record_id: "rec-123".into(),
            fingerprint: Some("kf:abcd".into()),
            classification: "personal".into(),
            allowed_purposes: BTreeSet::from([PURPOSE_RETRIEVE.to_owned()]),
            lineage: vec!["embed-rec-9".into()],
            lifecycle: "active".into(),
            created_at: "2026-11-24T00:00:00Z".into(),
            updated_at: "2026-11-24T00:00:00Z".into(),
        }
    }

    #[test]
    fn fabric_flag_refuses_everything_when_off() {
        assert!(matches!(
            validate_envelope_gated(&envelope(), false),
            Err(FabricError::Disabled)
        ));
        validate_envelope_gated(&envelope(), true).expect("enabled passes");
    }

    #[test]
    fn secrets_are_refused_entirely() {
        let mut obj = envelope();
        obj.classification = CLASSIFICATION_SECRET.to_owned();
        let err = validate_envelope_gated(&obj, true).expect_err("secret refused");
        assert!(err.to_string().contains("secrets live only in the vault"));
    }

    #[test]
    fn purposes_are_explicit_and_gated() {
        let obj = envelope();
        purpose_check(&obj, PURPOSE_RETRIEVE).expect("retrieve granted");
        let err = purpose_check(&obj, PURPOSE_TRAIN).expect_err("train NOT implied");
        assert!(err.to_string().contains("never implies other uses"));
        let err = purpose_check(&obj, PURPOSE_SYNC).expect_err("sync not implied");
        assert!(err.to_string().contains("purpose 'sync'"));
        let mut dead = envelope();
        dead.lifecycle = "tombstoned".into();
        assert!(matches!(
            purpose_check(&dead, PURPOSE_RETRIEVE),
            Err(FabricError::NotFound)
        ));
    }

    #[test]
    fn envelope_validation_catches_every_refuse_shape() {
        for class in ["SECRET", "credential", "unknown"] {
            let mut bad = envelope();
            bad.classification = class.into();
            assert!(validate_envelope_gated(&bad, true).is_err());
        }
        let mut bad = envelope();
        bad.lifecycle = "tombstoned".into();
        assert!(validate_envelope_gated(&bad, true).is_err());
        let mut bad = envelope();
        bad.namespace = "enterprise:acme".into();
        assert!(
            validate_envelope_gated(&bad, true).is_err(),
            "no tenant mixing in v1"
        );
        let mut bad = envelope();
        bad.object_kind = "whatever".into();
        assert!(validate_envelope_gated(&bad, true).is_err());
        let mut bad = envelope();
        bad.content_record_id.clear();
        assert!(
            validate_envelope_gated(&bad, true).is_err(),
            "no raw content in fabric"
        );
        let mut bad = envelope();
        bad.allowed_purposes.clear();
        assert!(validate_envelope_gated(&bad, true).is_err());
        let mut bad = envelope();
        bad.allowed_purposes = BTreeSet::from(["teleport".to_owned()]);
        assert!(validate_envelope_gated(&bad, true).is_err());
        let mut bad = envelope();
        bad.schema_version = 2;
        assert!(validate_envelope_gated(&bad, true).is_err());
    }

    #[test]
    fn delete_disclosure_is_honest_about_limits() {
        let obj = envelope();
        let d = delete_disclosure(&obj, vec!["embed-rec-9".into()]);
        assert_eq!(d.lineage_invalidated, vec!["embed-rec-9".to_owned()]);
        let text = d.disclosure.join(" ");
        assert!(text.contains("offline replicas"));
        assert!(text.contains("NOT machine-unlearned"));
        assert!(text.contains("rebuilt by the caller"));
    }

    #[test]
    fn bridge_populates_envelopes_from_learning_sources() {
        // The bridge wraps existing governed data as fabric envelopes with
        // purposes derived from consent — no invention, no dummy data.
        let s = bridge_source("desktop-teach", "Desktop teach notes", "C:/teach", false);
        assert!(
            s.allowed_purposes.contains("retrieve"),
            "connected = retrieval"
        );
        assert!(
            !s.allowed_purposes.contains("train"),
            "not-eligible = no training"
        );
        let eligible = bridge_source("auto-ds", "AutoLearn DS", "C:/ds", true);
        assert!(
            eligible.allowed_purposes.contains("train"),
            "training_eligible → train purpose"
        );
        assert!(eligible.allowed_purposes.contains("retrieve"));
        // Secrets are still refused even through the bridge (Law C holds).
        let mut secret = crate::data_fabric::bridge_source("sec", "Secret", "C:/secrets", false);
        secret.classification = "secret".into();
        let err = validate_envelope_gated(&secret, true).expect_err("secret refused even bridged");
        assert!(err.to_string().contains("secrets live only in the vault"));
        // This pure gated test owns no process-wide environment state.
    }

    #[test]
    fn list_envelopes_scans_the_vault_and_skips_tombstones() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("UNOONE");
        unoone_vault_core::Vault::create(&root, b"fabric-list-test").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&root).expect("open");
        vault.unlock(b"fabric-list-test").expect("unlock");
        let obj_a = envelope();
        let mut obj_b = envelope();
        obj_b.object_id = "b2a7c3d5-1111-4222-8333-444455556666".into();
        obj_b.object_kind = "source".into();
        obj_b.origin_ref = "file://test-source".into();
        put_envelope_gated(&mut vault, &obj_a, "DESKTOP", true).expect("put a");
        put_envelope_gated(&mut vault, &obj_b, "DESKTOP", true).expect("put b");
        let listed = list_envelopes_gated(&root, &vault, true).expect("list");
        assert_eq!(listed.len(), 2, "both active envelopes listed");
        delete_envelope_gated(&mut vault, &obj_b.object_id, "DESKTOP", true).expect("tombstone b");
        let after = list_envelopes_gated(&root, &vault, true).expect("list after tombstone");
        assert_eq!(after.len(), 1, "tombstoned records are excluded");
        assert_eq!(after[0].object_id, obj_a.object_id);
    }

    #[test]
    fn store_roundtrip_put_load_tombstone_through_the_real_vault() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("UNOONE");
        unoone_vault_core::Vault::create(&root, b"fabric-test").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&root).expect("open");
        vault.unlock(b"fabric-test").expect("unlock");
        let obj = envelope();
        put_envelope_gated(&mut vault, &obj, "DESKTOP", true).expect("put");
        let loaded = load_envelope_gated(&vault, &obj.object_id, true).expect("load");
        assert_eq!(loaded.object_id, obj.object_id);
        purpose_check(&loaded, PURPOSE_RETRIEVE).expect("purpose survives the round trip");
        let d = delete_envelope_gated(&mut vault, &obj.object_id, "DESKTOP", true).expect("delete");
        assert_eq!(d.object_id, obj.object_id);
        assert!(matches!(
            load_envelope_gated(&vault, &obj.object_id, true),
            Err(FabricError::NotFound)
        ));
    }
}
