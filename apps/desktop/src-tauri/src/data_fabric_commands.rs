//! Data Fabric commands (ADR-UNOONE-001, P2 layer) — the typed surfaces over
//! the P1 spine. Every command re-checks `UNOONE_DATA_FABRIC=1`: with the
//! flag off each one is a typed refusal, never a silent no-op. Main window
//! only (the fabric is an owner surface, like vault + training).

use crate::data_fabric::{
    load_envelope, purpose_check, put_envelope, DeleteDisclosure, FabricError, FabricObject,
};
use crate::DesktopVaultState;

fn gate() -> Result<(), String> {
    if crate::data_fabric::data_fabric_enabled() {
        Ok(())
    } else {
        Err("the data fabric is staged default-OFF — set the fabric flag to enable it".into())
    }
}

fn err(e: FabricError) -> String {
    e.to_string()
}

/// The honest heartbeat the Data Controls page polls (no event fetch needed).
#[tauri::command]
pub async fn fabric_status(window: tauri::WebviewWindow) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    Ok(serde_json::json!({
        "enabled": crate::data_fabric::data_fabric_enabled(),
        "purposes": ["retrieve", "train", "sync", "export"],
    }))
}

#[tauri::command]
pub async fn fabric_object_put(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    envelope: FabricObject,
    purposes: Vec<String>,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    gate()?;
    // Untrusted IPC must not provide an alternate import/upsert or grant
    // path. Trusted learning-source population is a separate command.
    let _ = (state, envelope, purposes);
    Err("Raw envelope writes are disabled. Refresh connected sources instead.".into())
}

#[tauri::command]
pub async fn fabric_object_get(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    object_id: String,
    purpose: Option<String>,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    gate()?;
    let purpose = purpose.unwrap_or_else(|| crate::data_fabric::PURPOSE_RETRIEVE.to_owned());
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock the original Vault")?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault.lock().map_err(|e| format!("State lock error: {e}"))?;
        let v = vault_opt
            .as_ref()
            .filter(|v| pass.valid(v))
            .ok_or("Vault changed")?;
        let obj = load_envelope(v, &object_id).map_err(err)?;
        purpose_check(&obj, &purpose).map_err(err)?;
        if !pass.valid(v) {
            return Err("Vault changed".into());
        }
        Ok(serde_json::json!({ "object": obj }))
    })
    .await
    .map_err(|e| format!("Fabric worker failed: {e}"))?
}

/// The populate path: syncs learning sources as governed fabric envelopes
/// (idempotent puts). The Data Controls page calls this on load.
#[tauri::command]
pub async fn fabric_populate(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    gate()?;
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock the original Vault")?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _commit = crate::session_commit::post_run(|| pass.current()).ok_or("Vault changed")?;
        gate()?;
        let mut vault_opt = vault.lock().map_err(|e| format!("State lock error: {e}"))?;
        let v = vault_opt
            .as_mut()
            .filter(|v| pass.valid(v))
            .ok_or("Vault changed")?;
        let count = crate::data_fabric::bridge_populate_checked(v, |owner| pass.valid(owner))
            .map_err(|e| e.to_string())?;
        Ok(serde_json::json!({ "synced": count }))
    })
    .await
    .map_err(|e| format!("Fabric worker failed: {e}"))?
}

/// The governance-surface list (the Data Controls page's read).
#[tauri::command]
pub async fn fabric_object_list(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    gate()?;
    // SECURITY CURE (audit #6, 2026-11-25): the vault root comes from the
    // server state like every other fabric command — never from the caller.
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock the original Vault")?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault.lock().map_err(|e| format!("State lock error: {e}"))?;
        let v = vault_opt
            .as_ref()
            .filter(|v| pass.valid(v))
            .ok_or("Vault changed")?;
        let objects = crate::data_fabric::list_envelopes(v.vault_root(), v).map_err(err)?;
        if !pass.valid(v) {
            return Err("Vault changed".into());
        }
        Ok(serde_json::json!({ "objects": objects, "count": objects.len() }))
    })
    .await
    .map_err(|e| format!("Fabric worker failed: {e}"))?
}

#[tauri::command]
pub async fn fabric_object_delete(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    object_id: String,
) -> Result<DeleteDisclosure, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    gate()?;
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock the original Vault")?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let reviewed = {
            let guard = vault.lock().map_err(|_| "Vault unavailable")?;
            let v=guard.as_ref().filter(|v|pass.valid(v)).ok_or("Vault changed")?;
            load_envelope(v,&object_id).map_err(err)?
        };
        if !pass.current() || !crate::deploy::confirm(format!("Remove the {} Fabric reference {} from this Vault? This does not delete the source or offline copies.", reviewed.object_kind, reviewed.object_id)) {
            return Err("Removal cancelled".into());
        }
        let _commit = crate::session_commit::post_run(||pass.current()).ok_or("Vault changed")?;
        gate()?;
        let mut vault_opt = vault.lock().map_err(|e| format!("State lock error: {e}"))?;
        let v = vault_opt.as_mut().filter(|v|pass.valid(v)).ok_or("Vault changed")?;
        if load_envelope(v,&object_id).map_err(err)? != reviewed || !pass.valid(v) {
            return Err("Vault or reference changed; review again".into());
        }
        crate::data_fabric::delete_envelope(v, &object_id, "DESKTOP").map_err(err)
    })
    .await
    .map_err(|e| format!("Fabric worker failed: {e}"))?
}

#[tauri::command]
pub async fn fabric_purpose_grant(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    object_id: String,
    purpose: String,
    grant: bool,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    gate()?;
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock the original Vault")?;
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !crate::data_fabric::KNOWN_PURPOSES.contains(&purpose.as_str())
            || (grant && purpose == crate::data_fabric::PURPOSE_TRAIN)
        {
            return Err("Unsupported grant. Training requires the dedicated consent flow.".into());
        }
        let reviewed = {
            let guard = vault.lock().map_err(|_| "Vault unavailable")?;
            let v = guard.as_ref().filter(|v| pass.valid(v)).ok_or("Vault changed")?;
            load_envelope(v, &object_id).map_err(err)?
        };
        // Empty envelopes are invalid. Never turn a checkbox into an
        // unconfirmed deletion or invent a replacement purpose.
        let remove = !grant && reviewed.allowed_purposes.len() == 1
            && reviewed.allowed_purposes.contains(&purpose);
        if grant || remove {
            let prompt = if remove {
                format!("Revoke the last purpose ({purpose}) and remove the {} Fabric reference {} from this Vault? This does not delete the source, change source consent or erase offline copies.", reviewed.object_kind, reviewed.object_id)
            } else {
                format!("Grant {purpose} for the {} Fabric reference {} in this Vault?", reviewed.object_kind, reviewed.object_id)
            };
            if !pass.current() || !crate::deploy::confirm(prompt) {
                return Err("Purpose change cancelled".into());
            }
        }
        let _commit = crate::session_commit::post_run(|| pass.current()).ok_or("Vault changed")?;
        gate()?;
        let mut vault_opt = vault.lock().map_err(|e| format!("State lock error: {e}"))?;
        let v = vault_opt
            .as_mut()
            .filter(|v| pass.valid(v))
            .ok_or("Vault changed")?;
        let obj = load_envelope(v, &object_id).map_err(err)?;
        if reviewed != obj || !pass.valid(v) {
            return Err("Vault or reference changed; review again".into());
        }
        if remove {
            let removal = crate::data_fabric::delete_envelope(v, &object_id, "DESKTOP").map_err(err)?;
            return Ok(serde_json::json!({"object_id":object_id, "purpose":purpose, "granted":false, "removal":removal}));
        }
        let mut purposes = obj.allowed_purposes.clone();
        if grant {
            purposes.insert(purpose.clone());
        } else {
            purposes.remove(&purpose);
        }
        let mut next = obj;
        next.allowed_purposes = purposes;
        next.updated_at = crate::learning_dataset::now_iso();
        let device_id = next.owner_device_id.clone();
        put_envelope(v, &next, &device_id).map_err(err)?;
        Ok(serde_json::json!({ "object_id": object_id, "purpose": purpose, "granted": grant }))
    })
    .await
    .map_err(|e| format!("Fabric worker failed: {e}"))?
}

#[tauri::command]
pub async fn fabric_set_flag(
    window: tauri::WebviewWindow,
    enabled: bool,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    std::env::set_var("UNOONE_DATA_FABRIC", if enabled { "1" } else { "0" });
    Ok(serde_json::json!({ "fabric_enabled": enabled }))
}
