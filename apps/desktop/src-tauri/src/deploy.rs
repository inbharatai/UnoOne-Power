//! Native setup accepts no URL, path, plan, key or approval from web content.
use crate::{
    activation, embed_runtime, llama, local_roots, provisioning, startup, DesktopVaultState,
};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
};
use tauri::{Emitter, Manager};
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static STOP: AtomicBool = AtomicBool::new(false);
pub(crate) fn active() -> bool {
    BUSY.try_lock().is_err()
}
pub(crate) fn interrupt() {
    STOP.store(true, SeqCst)
}
pub(crate) fn confirm(text: String) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO,
        };
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        if text.contains('\0') || text.len() > 3600 {
            return false;
        }
        // SAFETY: both terminated UTF-16 buffers remain live throughout the native dialog.
        return unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                wide(&text).as_ptr(),
                wide("UnoOne • Approve local AI").as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
            )
        } == IDYES;
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        false
    }
}
fn current(app: &tauri::AppHandle, root: &Path, epoch: u64) -> bool {
    let state = app.state::<DesktopVaultState>();
    let boot = app.state::<startup::StartupCoordinator>();
    !STOP.load(SeqCst)
        && state.lock_epoch.load(SeqCst) == epoch
        && state.is_unlocked_mirror()
        && state
            .vault_root
            .lock()
            .is_ok_and(|r| Path::new(r.as_str()) == root)
        && boot.is_local()
        && boot.require_selected_root(root).is_ok()
}
pub async fn setup(app: tauri::AppHandle, epoch: u64) -> Result<String, String> {
    let _guard = BUSY
        .try_lock()
        .map_err(|_| "Local setup is already running")?;
    STOP.store(false, SeqCst);
    let root = local_roots(&app)?.0;
    let check = || {
        if current(&app, &root, epoch) {
            Ok(())
        } else {
            Err("Setup stopped. Unlock the same local Vault and retry.")
        }
    };
    check()?;
    let generation = app
        .state::<llama::ModelManagerState>()
        .deployment_generation();
    let r = root.clone();
    let installed = tauri::async_runtime::spawn_blocking(move || activation::open(&r))
        .await
        .map_err(|_| "Cannot check local installation")??;
    if let Some(pair) = installed {
        return serve(&app, &root, epoch, pair, generation).await;
    } else {
        if root
            .join("manifest.json")
            .try_exists()
            .map_err(|e| e.to_string())?
        {
            return Err("Existing model installation kept. Open Models to check it.".into());
        }
        let plan = provisioning::approved_plan(&root).await?;
        check()?;
        let expiry = chrono::DateTime::from_timestamp_millis(
            i64::try_from(plan.expires_at_ms).map_err(|_| "Invalid consent expiry")?,
        )
        .ok_or("Invalid consent expiry")?;
        let notices = plan
            .licences
            .iter()
            .map(|l| format!("{} · {} · approved · {}", l.id, l.revision, l.notice_sha256))
            .collect::<Vec<_>>()
            .join("\n");
        let msg=format!("Install local chat and private search on this PC?\n{} v{} from {}\nDownload: {} bytes. Total storage limit: {} bytes.\nOnly this exact initial pair on unmetered Wi-Fi/Ethernet, until {}. No cloud inference. Stop or revoke in setup.\n\nLicences (see supplied notices):\n{}\n\nPlan SHA-256: {}",plan.id,plan.version,plan.origin,plan.download_bytes,plan.store_bytes,expiry,notices,plan.plan_sha256);
        if msg.len() > 3600 || msg.contains('\0') {
            return Err(
                "Publisher notices exceed native review limits. No approval was saved.".into(),
            );
        }
        if !tauri::async_runtime::spawn_blocking(move || confirm(msg))
            .await
            .unwrap_or(false)
        {
            return Err("Not approved. No download started.".into());
        }
        check()?;
        provisioning::approve_plan(&root, &plan.plan_sha256).await?;
        if check().is_err() {
            provisioning::LocalConsentStore::open(&root)?.revoke()?;
            return Err("Approval interrupted; please review again".into());
        }
        let last = std::sync::atomic::AtomicU64::new(0);
        let bundle = provisioning::download_approved(&root, &STOP, |done, total| {
            let now = crate::provisioning_probe::now_ms();
            if done == total || now.saturating_sub(last.load(SeqCst)) > 500 {
                last.store(now, SeqCst);
                let _ = app.emit_to("main", "local-setup-progress", (done, total));
            }
        })
        .await?;
        check()?;
        provisioning::recheck_approved(&root, &bundle).await?;
        check()?;
        let owner = app.clone();
        let r = root.clone();
        tauri::async_runtime::spawn_blocking(move || {
            activation::install(&r, &bundle.candidate, || current(&owner, &r, epoch))
        })
        .await
        .map_err(|_| "Model publication worker stopped")??;
    }
    check()?;
    let r = root.clone();
    let pair = tauri::async_runtime::spawn_blocking(move || activation::open(&r))
        .await
        .map_err(|_| "Cannot check managed pair")??
        .ok_or("No installed managed pair")?;
    serve(&app, &root, epoch, pair, generation).await
}

// None is the only result that permits ordinary local discovery. Corruption,
// contention and failed admission are never interpreted as a missing pair.
#[tauri::command]
pub async fn resume_managed_pair(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<Option<String>, String> {
    crate::require_main(&window)?;
    let state = app.state::<DesktopVaultState>();
    let epoch = state.lock_epoch.load(SeqCst);
    let generation = app
        .state::<llama::ModelManagerState>()
        .deployment_generation();
    let root = local_roots(&app)
        .map_err(|_| "Local storage unavailable")?
        .0;
    // A prior unlock's cancelled worker may still be completing a digest.
    let _guard = tokio::time::timeout(std::time::Duration::from_secs(15), BUSY.lock())
        .await
        .map_err(|_| "Local setup is busy. Retry in Models after it finishes.")?;
    if state.lock_epoch.load(SeqCst) != epoch || !state.is_unlocked_mirror() {
        return Err("Unlock local storage first".into());
    }
    STOP.store(false, SeqCst);
    if !current(&app, &root, epoch) {
        return Err("Unlock local storage first".into());
    }
    let r = root.clone();
    let pair=tauri::async_runtime::spawn_blocking(move || activation::open(&r)).await
        .map_err(|_| "Local installation check interrupted")?
        .map_err(|_| "Local installation verification failed. Check the publisher release or repair in Models.")?;
    if !current(&app, &root, epoch) {
        return Err("Local startup interrupted".into());
    }
    if generation
        != app
            .state::<llama::ModelManagerState>()
            .deployment_generation()
    {
        return Err("Model startup interrupted".into());
    }
    let Some(pair) = pair else { return Ok(None) };
    serve(&app, &root, epoch, pair, generation).await.map(Some)
}

async fn serve(
    app: &tauri::AppHandle,
    root: &Path,
    epoch: u64,
    pair: activation::Pair,
    expected: u64,
) -> Result<String, String> {
    let manager = app.state::<llama::ModelManagerState>();
    let check = || {
        if current(app, root, epoch) && manager.deployment_generation() == expected {
            Ok(())
        } else {
            Err("Startup interrupted. Retry from Models.")
        }
    };
    check()?;
    let root_text = root
        .to_str()
        .ok_or("Unsupported installation path")?
        .to_owned();
    // Keep a live, exact resident; never displace a manual selection. The
    // status read prunes a dead child before the same-tier no-op decision.
    let lane = llama::model_lane_status(&manager);
    if !matches!(lane.as_str(), "LOADED" | "GENERATING") || manager.resident_pair(&pair).is_none() {
        if let Some(lease) = llama::InstalledStart::reserve(app, &pair, expected).await? {
            check()?;
            let selection = llama::select_desktop_model(
                app.clone(),
                root_text.clone(),
                app.state(),
                app.state(),
            )
            .await
            .map_err(|_| {
                "Signed chat admission failed. Check memory and installation integrity in Models."
            })?;
            check()?;
            lease
                .start_model_server(&root_text, &pair, selection.config)
                .await?;
        }
    }
    check()?;
    let (generation, initial) = manager
        .resident_pair(&pair)
        .ok_or("Chat identity differs from the managed pair")?;
    async fn chat_health(app: &tauri::AppHandle) -> Result<serde_json::Value, String> {
        tokio::time::timeout(
            std::time::Duration::from_secs(8),
            llama::check_model_health(app.state(), app.state()),
        )
        .await
        .map_err(|_| "Chat is busy. Retry in Models.")?
        .map_err(|_| "Chat health check failed. Unload and retry in Models.".into())
    }

    let health = chat_health(app).await?;
    if !health["model_id"].as_str().is_some_and(|id| !id.is_empty()) {
        return Err("Chat identity not confirmed".into());
    }
    let owner = app.clone();
    let r = root.to_path_buf();
    let ready = tauri::async_runtime::spawn_blocking(move || {
        let valid = || {
            current(&owner, &r, epoch)
                && owner
                    .state::<llama::ModelManagerState>()
                    .deployment_generation()
                    == expected
        };
        embed_runtime::ensure_for_setup(&owner, &root_text, valid).is_some()
    })
    .await
    .unwrap_or(false);
    check()?;
    let r = root.to_path_buf();
    let expected_embedding = pair.embedding.clone();
    let bound = tauri::async_runtime::spawn_blocking(move || {
        r.to_str()
            .is_some_and(|root| embed_runtime::ready_for_pair(root, &expected_embedding))
    })
    .await
    .unwrap_or(false);
    check()?;
    let after = chat_health(app).await?;
    let (end, now) = manager
        .resident_pair(&pair)
        .ok_or("Chat is no longer serving")?;
    check()?;
    if generation != end || !initial.ptr_eq(&now) || health["model_id"] != after["model_id"] {
        return Err("Chat changed during setup. Check Models.".into());
    }
    if !ready || !bound || after["embedding_ready"].as_bool() != Some(true) {
        return Err("Chat is ready. Private semantic search did not pass its check. Close memory-heavy apps and retry in Models.".into());
    }
    Ok("Local chat and private semantic search are ready.".into())
}

#[tauri::command]
pub async fn repair_managed_pair(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<String, String> {
    crate::require_main(&window)?;
    let _guard = BUSY
        .try_lock()
        .map_err(|_| "Stop setup and wait for it to finish first")?;
    let epoch = app.state::<DesktopVaultState>().lock_epoch.load(SeqCst);
    let root = local_roots(&app)?.0;
    STOP.store(false, SeqCst);
    if !current(&app, &root, epoch) {
        return Err("Unlock local storage first".into());
    }
    let state = app.state::<llama::ModelManagerState>();
    if llama::model_lane_status(&state) != "NOT_LOADED" {
        return Err("Stop the local model in Models first.".into());
    }
    let r = root.clone();
    let target = tauri::async_runtime::spawn_blocking(move || activation::repair_target(&r))
        .await
        .map_err(|_| "Repair check interrupted")??;
    if !current(&app, &root, epoch) {
        return Err("Vault changed".into());
    }
    let prompt=format!("Set aside the installed local AI pack?\n\nUse this only for a damaged or expired managed installation. Files are retained and still occupy storage. This stops private search and revokes download permission. Your Vault data is not changed. Replacing the pack requires separate approval.\n\nSelection SHA-256: {target}");
    if !tauri::async_runtime::spawn_blocking(move || confirm(prompt))
        .await
        .unwrap_or(false)
    {
        return Err("Repair cancelled".into());
    }
    let _writer = state
        .smartvm_activity_gate()
        .try_write_owned()
        .map_err(|_| "Another workload is active")?;
    if llama::model_lane_status(&state) != "NOT_LOADED" {
        return Err("Stop the local model in Models first.".into());
    }
    let host = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if !current(&host, &root, epoch) {
            return Err("Vault changed".to_owned());
        }
        let _commit = crate::session_commit::post_run(|| current(&host, &root, epoch))
            .ok_or("Vault changed")?;
        if activation::repair_target(&root)? != target {
            return Err("Repair selection changed".into());
        }
        let consent = provisioning::LocalConsentStore::open(&root)?;
        if !current(&host, &root, epoch) {
            return Err("Repair cancelled".into());
        }
        consent.revoke()?;
        embed_runtime::shutdown_embed_runtime();
        activation::detach(&root, &target, || current(&host, &root, epoch))
    })
    .await
    .map_err(|_| "Repair worker stopped")??;
    Ok("Prior pack retained. Choose Set up local chat and search to review a replacement.".into())
}
