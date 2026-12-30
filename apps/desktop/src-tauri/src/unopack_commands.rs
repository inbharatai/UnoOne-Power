//! Owner-only plaintext export and read-only, bounded comparison. A matching
//! checksum does not authenticate the writer or authorize a Vault mutation.

use crate::unopack::{
    build_unopack, verify_import, ImportDecision, Unopack, UnopackProvenance, UnopackRecord,
};
use crate::DesktopVaultState;

const CHAT_SOURCE_KIND: &str = "chat_turn";
const FABRIC_SOURCE_KIND: &str = "fabric_object";

/// Assemble UnopackRecords from the live vault: chat turns + fabric
/// envelopes. Bounded (≤200 threads × ≤500 turns) so the owner-facing action
/// can never turn into an unbounded scan.
fn assemble_records(
    vault_root: &std::path::Path,
    v: &unoone_vault_core::Vault,
) -> Result<(Vec<UnopackRecord>, Vec<String>), String> {
    use crate::chat_memory::{list_chat_threads, recall_thread_turns};

    let device = hostname();
    let now = crate::learning_dataset::now_iso();
    let mut records: Vec<UnopackRecord> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();

    // DEFECT CURE (live-caught 2026-11-25): the export FAILED when the data
    // fabric flag was off because list_envelopes enforces that gate.
    // UnoPack is independent of the fabric flag: when the fabric is off the
    // envelope section is simply empty and chat turns still export.
    let fabric_enabled = crate::data_fabric::data_fabric_enabled();
    for envelope in crate::data_fabric::list_envelopes_gated(vault_root, v, fabric_enabled)
        .unwrap_or_default()
        .into_iter()
        .take(2_000)
    {
        // A governed object marked unexportable stays out of every pack.
        if !envelope.allowed_purposes.contains("export") {
            skipped.push(format!("fabric:{} (no export purpose)", envelope.object_id));
            continue;
        }
        // Preserve identity for digest comparison. Provenance records the exporter.
        let classification = envelope.classification.clone();
        records.push(UnopackRecord {
            kind: FABRIC_SOURCE_KIND.into(),
            record_id: envelope.object_id.clone(),
            created_at: envelope.created_at.clone(),
            updated_at: envelope.updated_at.clone(),
            classification,
            content: serde_json::to_value(&envelope)
                .map_err(|e| format!("Envelope encode failed: {e}"))?,
            content_sha256: String::new(),
            provenance: UnopackProvenance {
                exported_at: now.clone(),
                origin_device: device.clone(),
                namespace: envelope.namespace.clone(),
            },
        });
    }

    // Chat threads (the conversation history) — classification `personal`.
    for thread in list_chat_threads(vault_root, v, 200) {
        let turns = recall_thread_turns(vault_root, v, &thread.id, 500);
        for turn in turns {
            // Recall tolerates older schemas; v1 preview does not.
            if turn.schema != crate::chat_memory::CHAT_TURN_SCHEMA
                || turn.session_id.trim().is_empty()
            {
                skipped.push(format!("chat:{} (unsupported turn)", thread.id));
                continue;
            }
            if turn.user_message.is_empty() && turn.assistant_message.is_empty() {
                continue;
            }
            let mut turn_content = match serde_json::to_value(&turn) {
                Ok(v) => v,
                Err(_) => {
                    skipped.push(format!("chat:{} (encode)", thread.id));
                    continue;
                }
            };
            // The pack stays schema-stable: schema/kind/session preserved so
            // the import path re-serializes an identical digest on re-export.
            if let Some(o) = turn_content.as_object_mut() {
                o.insert("pack_kind".into(), serde_json::json!(CHAT_SOURCE_KIND));
            }
            records.push(UnopackRecord {
                kind: CHAT_SOURCE_KIND.into(),
                record_id: crate::unopack::content_digest(&turn_content)
                    .trim_start_matches("sha256:")
                    .chars()
                    .take(12)
                    .collect::<String>(),
                created_at: turn.timestamp.clone(),
                updated_at: now.clone(),
                classification: "personal".into(),
                content: turn_content,
                content_sha256: String::new(),
                provenance: UnopackProvenance {
                    exported_at: now.clone(),
                    origin_device: device.clone(),
                    namespace: "personal".into(),
                },
            });
        }
    }

    Ok((records, skipped))
}

fn hostname() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string())
}

/// Build the pack and write it where the owner chose. Returns the manifest
/// summary (the UI can show: N records included, M excluded, digest) without
/// echoing any record content to the frontend.
#[tauri::command]
pub async fn unopack_export(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    output_path: Option<String>,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    if output_path.is_some() {
        return Err("Exports use a new file in the private UnoPack folder only.".into());
    }
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock local storage first")?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (pack,excluded,root)={
            let g=vault.lock().map_err(|_|"Vault unavailable")?;
            let v=g.as_ref().filter(|v|pass.valid(v)).ok_or("Unlock the original Vault")?;
            let root=v.vault_root().to_path_buf();
            let (mut records,skipped)=assemble_records(&root,v)?;let total=records.len();
            records.retain(|r|{
                let mut body=String::new();
                if r.kind==CHAT_SOURCE_KIND {
                    let user=r.content["user_message"].as_str().unwrap_or("");
                    if crate::learning_skills::runtime09::reserved(user){return false}
                    body.push_str(user);body.push(' ');body.push_str(r.content["assistant_message"].as_str().unwrap_or(""));
                }else{body=r.content.to_string();}
                let lower=body.to_ascii_lowercase();
                crate::learning_dataset::pii_secret_flags(&body).is_empty() && !["password", "api_key", "access_token", "bearer ","recovery phrase", "private key"].iter().any(|k|lower.contains(k))
            });
            let excluded=skipped.len()+total-records.len();
            (build_unopack(&records,&hostname()).map_err(|e|e.to_string())?,excluded,root)
        };
        verify_import(&pack, &Default::default())
            .map_err(|_| "Cannot export inconsistent record identities")?;
        for row in &pack.records { preview_kind(row)?; }
        let body=serde_json::to_vec(&pack).map_err(|e|e.to_string())?;
        if !pass.current() || !crate::deploy::confirm(format!("Export {} eligible records in readable plaintext?\nThis bounded snapshot is NOT an encrypted backup. Personal information may remain. Only export to your own private device. Excluded by filters: {}.\nDestination: {}",pack.manifest.record_count,excluded,root.join("UnoPack").display())) {return Err("Export cancelled".into())}
        let _guard=crate::session_commit::post_run(||pass.current()).ok_or("Vault changed")?;
        // The native prompt released the Vault. A deletion or revocation
        // during review must invalidate the snapshot before plaintext I/O.
        let live = vault.lock().map_err(|_| "Vault unavailable")?;
        let v = live.as_ref().filter(|v| pass.valid(v)).ok_or("Vault changed")?;
        let digests = existing_digests(&root, v)?;
        if pack.records.iter().any(|row| !digests.contains(&row.content_sha256)) {
            return Err("Records or permissions changed. Review a new export.".into());
        }
        let has_fabric = pack.records.iter().any(|row| row.kind == FABRIC_SOURCE_KIND);
        let output_path = crate::pack_io::write(&root, &body, || {
            pass.valid(v) && (!has_fabric || crate::data_fabric::data_fabric_enabled())
        })?;
        let m = &pack.manifest;
        Ok(serde_json::json!({
            "saved": true,
            "path": output_path,
            "record_count": m.record_count,
            "classifications": m.classifications,
            "purposes": m.purposes,
            "exclusions": m.exclusions,
            "excluded_records": excluded,
            "pack_sha256": m.pack_sha256,
        }))
    })
    .await
    .map_err(|e| format!("UnoPack worker failed: {e}"))?
}

// v1 hashes omit kind, classification, namespace and timestamps. Cross-check
// against the typed payload rather than trusting these labels in the summary.
fn preview_kind(row: &UnopackRecord) -> Result<(), String> {
    let refused = "Unsupported or inconsistent UnoPack record";
    match row.kind.as_str() {
        CHAT_SOURCE_KIND => {
            let turn: crate::chat_memory::ChatTurn =
                serde_json::from_value(row.content.clone()).map_err(|_| refused)?;
            if turn.kind != CHAT_SOURCE_KIND
                || turn.schema != crate::chat_memory::CHAT_TURN_SCHEMA
                || turn.session_id.trim().is_empty()
                || row.content["pack_kind"] != CHAT_SOURCE_KIND
                || row.created_at != turn.timestamp
                || row.updated_at != row.provenance.exported_at
                || row.classification != "personal"
                || row
                    .content_sha256
                    .strip_prefix("sha256:")
                    .and_then(|d| d.get(..12))
                    != Some(row.record_id.as_str())
            {
                return Err(refused.into());
            }
        }
        FABRIC_SOURCE_KIND => {
            let obj: crate::data_fabric::FabricObject =
                serde_json::from_value(row.content.clone()).map_err(|_| refused)?;
            crate::data_fabric::validate_envelope_gated(
                &obj,
                crate::data_fabric::data_fabric_enabled(),
            )
            .map_err(|_| "Enable Data Fabric and use a valid personal envelope")?;
            if row.record_id != obj.object_id
                || row.classification != obj.classification
                || row.created_at != obj.created_at
                || row.updated_at != obj.updated_at
                || !obj
                    .allowed_purposes
                    .contains(crate::data_fabric::PURPOSE_EXPORT)
            {
                return Err(refused.into());
            }
        }
        _ => return Err(refused.into()),
    }
    Ok(())
}

/// Compare only. No IPC result is a grant, receipt or replay token.
#[tauri::command]
pub async fn unopack_import_preview(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    input_path: String,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock original Vault")?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let root = {
            let guard = vault.lock().map_err(|_| "Vault unavailable")?;
            guard
                .as_ref()
                .filter(|v| pass.valid(v))
                .ok_or("Vault changed")?
                .vault_root()
                .to_path_buf()
        };
        let input = std::path::Path::new(&input_path);
        if input.parent() != Some(root.join("UnoPack").as_path()) {
            return Err("Preview a file in your own UnoPack folder.".to_owned());
        }
        let body = crate::pack_io::read(input)?;
        let pack: Unopack = serde_json::from_slice(&body).map_err(|_| "Invalid UnoPack JSON")?;
        if pack.records.is_empty() || pack.records.len() > 102_000 {
            return Err("Empty or oversized UnoPack".into());
        }
        let decisions = verify_import(&pack, &Default::default())
            .map_err(|_| "Invalid UnoPack version, checksums or record identities")?;
        for row in &pack.records {
            preview_kind(row)?;
        }
        let guard = vault.lock().map_err(|_| "Vault unavailable")?;
        let v = guard
            .as_ref()
            .filter(|v| pass.valid(v))
            .ok_or("Vault changed")?;
        let existing = existing_digests(&root, v)?;
        let (mut matches, mut repeated, mut collisions, mut pointers) =
            (0usize, 0usize, 0usize, 0usize);
        for (row, decision) in pack.records.iter().zip(decisions) {
            if matches!(decision, ImportDecision::Skip { .. }) {
                repeated += 1;
                continue;
            }
            if existing.contains(&row.content_sha256) {
                matches += 1;
                continue;
            }
            if row.kind == FABRIC_SOURCE_KIND {
                if crate::data_fabric::occupied(v, &row.record_id)
                    .map_err(|_| "Cannot verify fabric identity")?
                {
                    collisions += 1;
                } else {
                    pointers += 1;
                }
            }
        }
        if !pass.valid(v) {
            return Err("Vault changed".into());
        }
        Ok(serde_json::json!({
            "record_count":pack.records.len(), "matches":matches, "repeated":repeated,
            "occupied":collisions,"unmatched_pointers":pointers,
            "unmatched_chats":pack.records.len()-matches-repeated-collisions-pointers,
            "pack_sha256":pack.manifest.pack_sha256, "apply_enabled":false,
        }))
    })
    .await
    .map_err(|_| "UnoPack comparison unavailable")?
}

/// A bounded comparison set; never use a miss as permission to insert.
fn existing_digests(
    vault_root: &std::path::Path,
    v: &unoone_vault_core::Vault,
) -> Result<std::collections::BTreeSet<String>, String> {
    use crate::chat_memory::{list_chat_threads, recall_thread_turns};
    let mut digests = std::collections::BTreeSet::new();
    for envelope in crate::data_fabric::list_envelopes(vault_root, v)
        .unwrap_or_default()
        .into_iter()
        .take(2_000)
    {
        let content =
            serde_json::to_value(&envelope).map_err(|e| format!("Envelope encode failed: {e}"))?;
        digests.insert(crate::unopack::content_digest(&content));
    }
    for thread in list_chat_threads(vault_root, v, 200) {
        for turn in recall_thread_turns(vault_root, v, &thread.id, 500) {
            let mut turn_content = match serde_json::to_value(&turn) {
                Ok(c) => c,
                Err(_) => continue,
            };
            if let Some(o) = turn_content.as_object_mut() {
                o.insert("pack_kind".into(), serde_json::json!(CHAT_SOURCE_KIND));
            }
            digests.insert(crate::unopack::content_digest(&turn_content));
        }
    }
    Ok(digests)
}

/// Execute the confirmed import only when Vault provides transactional,
/// no-replace creation. Even lab builds must not fall back to an upsert loop.
#[tauri::command]
pub async fn unopack_import(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    input_path: String,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    let _ = (state, input_path);
    Err("UnoPack is comparison-only. No Vault changes were made.".into())
}

#[test]
fn preview_checks_payload_binding_not_just_body_hash() {
    let turn = crate::chat_memory::ChatTurn::new("demo", "example", "answer");
    let mut content = serde_json::to_value(&turn).unwrap();
    content["pack_kind"] = serde_json::json!(CHAT_SOURCE_KIND);
    let digest = crate::unopack::content_digest(&content);
    let mut row = UnopackRecord {
        kind: CHAT_SOURCE_KIND.into(),
        record_id: digest[7..19].to_owned(),
        created_at: turn.timestamp.clone(),
        updated_at: turn.timestamp.clone(),
        classification: "personal".into(),
        content,
        content_sha256: digest,
        provenance: UnopackProvenance {
            exported_at: turn.timestamp,
            origin_device: "demo".into(),
            namespace: "personal".into(),
        },
    };
    preview_kind(&row).unwrap();
    row.updated_at = "mismatch".into();
    assert!(preview_kind(&row).is_err());
    row.updated_at = row.provenance.exported_at.clone();
    row.classification = "public".into();
    assert!(preview_kind(&row).is_err());
    row.classification = "personal".into();
    row.kind = "other".into();
    assert!(preview_kind(&row).is_err());
}

// Extracted by scripts/portability-check for its synthetic legacy roundtrip
// only. These are not compiled into the desktop executable.
#[cfg(test)]
#[allow(dead_code)]
fn import_chat_turn(
    v: &mut unoone_vault_core::Vault,
    record: &UnopackRecord,
) -> Result<(), String> {
    use crate::chat_memory::ChatTurn;
    let turn: ChatTurn = serde_json::from_value(record.content.clone())
        .map_err(|e| format!("turn decode failed: {e}"))?;
    crate::chat_memory::save_chat_turn_to_vault(v, &turn).map(|_| ())
}

#[cfg(test)]
#[allow(dead_code)]
fn import_fabric(
    v: &mut unoone_vault_core::Vault,
    record: &UnopackRecord,
    device: &str,
) -> Result<(), String> {
    let envelope: crate::data_fabric::FabricObject = serde_json::from_value(record.content.clone())
        .map_err(|e| format!("envelope decode failed: {e}"))?;
    crate::data_fabric::put_envelope(v, &envelope, device)
        .map(|_| ())
        .map_err(|e| e.to_string())
}
