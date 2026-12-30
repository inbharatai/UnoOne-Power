//! A Vault-scoped preference for a previously verified user model.
use super::*;
use std::sync::atomic::Ordering;
use unoone_vault_core::{Record, RecordType, Vault, VaultError};

const ID: &str = "5c4a5e70-ab48-4b9d-9d6e-38e4e94a32f8";
const ORIGIN: &str = "smartdeploy";

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApprovedModel {
    model_path: String,
    model_sha256: String,
    projector: Option<(String, String)>,
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn checked_path(root: &str, path: &str) -> Result<PathBuf, String> {
    let install = std::fs::canonicalize(root).map_err(|_| "Local model root unavailable")?;
    let path = std::fs::canonicalize(path).map_err(|_| "Startup model file unavailable")?;
    if !path.is_file()
        || (!is_registered_weight(root, &path)
            && !["MODELS/DESKTOP", "MODELS/MOBILE"].iter().any(|dir| {
                std::fs::canonicalize(install.join(dir))
                    .is_ok_and(|base| base.starts_with(&install) && path.starts_with(base))
            }))
    {
        return Err(
            "Register this model in the current installation before enabling startup.".into(),
        );
    }
    Ok(path)
}

impl ApprovedModel {
    pub(super) fn require_current(
        &self,
        state: &crate::DesktopVaultState,
        root: &str,
    ) -> Result<(), String> {
        let epoch = state.lock_epoch.load(Ordering::SeqCst);
        if with_vault(state, root, epoch, |vault| read(vault))?.as_ref() != Some(self) {
            return Err("Automatic startup was turned off or the startup model changed".into());
        }
        Ok(())
    }

    pub(super) fn for_launch(
        root: &str,
        model: &ModelInfo,
        config: &ModelConfig,
        digest: &str,
        projector_digest: Option<&str>,
    ) -> Result<Self, String> {
        if !model.user_provided || !unlisted_paths_equal(&model.path, &config.model_path) {
            return Err("Only the selected running user model can be remembered.".into());
        }
        let path = checked_path(root, &model.path)?;
        let projector = match (&config.mmproj_path, projector_digest) {
            (Some(file), Some(digest)) if valid_digest(digest) => {
                checked_user_projector(model, &path, file)?;
                Some((file.clone(), digest.into()))
            }
            (None, None) => None,
            _ => return Err("Startup projector digest unavailable".into()),
        };
        if !valid_digest(digest) {
            return Err("Startup model digest unavailable".into());
        }
        Ok(Self {
            model_path: model.path.clone(),
            model_sha256: digest.into(),
            projector,
        })
    }

    pub(super) fn apply_pins(
        &self,
        root: &str,
        model: &ModelInfo,
        mut file: crate::provisioning::LocalModelFile,
    ) -> Result<crate::provisioning::LocalModelFile, String> {
        let model_path = checked_path(root, &self.model_path)?;
        if !model.user_provided
            || !valid_digest(&self.model_sha256)
            || checked_path(root, &model.path)? != model_path
            || checked_path(root, &file.path.to_string_lossy())? != model_path
        {
            return Err("Approved local model identity changed".into());
        }
        file.expected_sha256 = Some(self.model_sha256.clone());
        file.expected_mmproj_sha256 = match (&self.projector, &file.mmproj_path) {
            (Some((expected, digest)), Some(selected)) if valid_digest(digest) => {
                let expected = checked_user_projector(model, &model_path, expected)?;
                if checked_user_projector(model, &model_path, &selected.to_string_lossy())?
                    != expected
                {
                    return Err("Approved startup projector changed".into());
                }
                Some(digest.clone())
            }
            (None, None) => None,
            _ => return Err("Approved startup projector changed".into()),
        };
        Ok(file)
    }
}

fn read(vault: &Vault) -> Result<Option<ApprovedModel>, String> {
    match vault.read_record(ID) {
        Ok((record, body)) if record.origin_platform == ORIGIN && body.len() <= 32_768 => {
            serde_json::from_slice(&body).map_err(|_| "Invalid startup model preference".into())
        }
        Err(VaultError::VaultNotFound(_)) => Ok(None),
        _ => Err("Startup model preference could not be verified".into()),
    }
}

fn with_vault<T>(
    state: &crate::DesktopVaultState,
    root: &str,
    epoch: u64,
    action: impl FnOnce(&mut Vault) -> Result<T, String>,
) -> Result<T, String> {
    let current = || state.lock_epoch.load(Ordering::SeqCst) == epoch;
    let _session = crate::session_commit::post_run(current).ok_or("Vault session changed")?;
    let mut slot = state.vault.lock().map_err(|_| "Vault unavailable")?;
    let vault = slot
        .as_mut()
        .filter(|vault| {
            vault.is_unlocked() && unlisted_paths_equal(&vault.vault_root().to_string_lossy(), root)
        })
        .ok_or("Unlock the selected installation")?;
    if !current() {
        return Err("Vault session changed".into());
    }
    action(vault)
}

fn require_local(startup: &crate::startup::StartupCoordinator, root: &str) -> Result<(), String> {
    if !startup.is_local() {
        return Err("Startup preference is available for local installations".into());
    }
    startup.require_selected_root(Path::new(root))
}

#[tauri::command]
pub(crate) async fn local_startup_preference(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
    vault: tauri::State<'_, crate::DesktopVaultState>,
    vault_root: String,
    enabled: Option<bool>,
    expected_model_path: Option<String>,
) -> Result<Option<String>, String> {
    crate::require_main(&window)?;
    require_local(&startup, &vault_root)?;
    let epoch = vault.lock_epoch.load(Ordering::SeqCst);
    let manager = if enabled == Some(true) {
        Some(state.manager.lock().await)
    } else {
        None
    };
    let preference = match manager.as_ref() {
        Some(slot) => Some(
            slot.as_ref()
                .filter(|manager| manager.server_identity_alive_or_pruned())
                .and_then(|manager| manager.owner_startup.get())
                .ok_or("Load a user model successfully before enabling automatic startup")?
                .clone(),
        ),
        None => None,
    };
    if let Some(expected) = expected_model_path {
        if !preference
            .as_ref()
            .is_some_and(|p| unlisted_paths_equal(&p.model_path, &expected))
        {
            return Err("The selected model is not the one currently running".into());
        }
    }
    with_vault(&vault, &vault_root, epoch, |vault| {
        let approved = if enabled.is_some() {
            let body =
                serde_json::to_vec(&preference).map_err(|_| "Cannot encode startup preference")?;
            let mut record = Record::new(RecordType::ContextSnapshot, ORIGIN, "local");
            record.record_id = ID.into();
            vault
                .write_record(record, &body)
                .map_err(|_| "Cannot save startup preference")?;
            preference
        } else {
            read(vault)?
        };
        Ok(approved.and_then(|p| {
            Path::new(&p.model_path)
                .file_stem()
                .map(|name| name.to_string_lossy().into_owned())
        }))
    })
}

#[tauri::command]
pub(crate) async fn resume_approved_local_model(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
    vault: tauri::State<'_, crate::DesktopVaultState>,
    vault_root: String,
) -> Result<bool, String> {
    crate::require_main(&window)?;
    require_local(&startup, &vault_root)?;
    if crate::activation::open(Path::new(&vault_root))?.is_some() {
        return Ok(false);
    }
    let generation = state.generation.load(Ordering::SeqCst);
    let epoch = vault.lock_epoch.load(Ordering::SeqCst);
    let Some(approved) = with_vault(&vault, &vault_root, epoch, |vault| read(vault))? else {
        return Ok(false);
    };
    let config = ModelConfig {
        model_path: approved.model_path.clone(),
        mmproj_path: approved.projector.as_ref().map(|(path, _)| path.clone()),
        ..get_model_config()
    };
    start_model_server_in_epoch(
        config,
        vault_root,
        app,
        state,
        startup,
        vault,
        true,
        None,
        generation,
        None,
        Some(&approved),
    )
    .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_preference_is_opt_in_and_revocable_in_the_vault() {
        let temp = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let root = temp.path().join("install");
        let password = b"synthetic-startup-test-password";
        Vault::create(&root, password).unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(password).unwrap();
        assert!(read(&vault).unwrap().is_none());

        let approved = ApprovedModel {
            model_path: "model.gguf".into(),
            model_sha256: "a".repeat(64),
            projector: Some(("projector.gguf".into(), "b".repeat(64))),
        };
        let mut record = Record::new(RecordType::ContextSnapshot, ORIGIN, "local");
        record.record_id = ID.into();
        vault
            .write_record(
                record.clone(),
                &serde_json::to_vec(&Some(&approved)).unwrap(),
            )
            .unwrap();
        drop(vault);
        let mut reopened = Vault::open(&root).unwrap();
        reopened.unlock(password).unwrap();
        assert!(read(&reopened).unwrap().as_ref() == Some(&approved));
        reopened.write_record(record, b"null").unwrap();
        assert!(read(&reopened).unwrap().is_none());
    }
}
