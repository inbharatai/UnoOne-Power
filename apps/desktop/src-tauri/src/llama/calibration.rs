//! Private, sequential, opt-in cold boot measurements. Never publishes a
//! manager, port or role. boot_pair independently re-admits both artifacts.
use super::*;
use crate::{
    provisioning as p,
    provisioning_probe::{now_ms, probe},
    roles,
};
use std::sync::atomic::{AtomicBool, Ordering};
use unoone_model_admission::DeviceProbe;

static CLAIMED: AtomicBool = AtomicBool::new(false);

fn claim(flag: &AtomicBool, dual: bool, setting: Option<&str>) -> bool {
    dual && setting == Some("1") && !flag.swap(true, Ordering::SeqCst)
}

fn base_only(config: &ModelConfig) -> bool {
    config.lora_adapter_path.is_none()
        && config.lora_adapter_sha256.is_none()
        && config.lora_base_sha256.is_none()
        && config.spec_draft_model_path.is_none()
}

fn enough(need: u64, ram: Option<f64>, commit: Option<u64>) -> bool {
    need >= p::LOCAL_AVAILABLE_RESERVE_BYTES
        && ram.is_some_and(|gib| gib.is_finite() && gib * 1073741824.0 >= need as f64)
        && commit.is_some_and(|bytes| bytes >= need)
}

struct Session<'a> {
    app: &'a tauri::AppHandle,
    state: &'a ModelManagerState,
    root: &'a str,
    generation: u64,
    epoch: u64,
    manifest: roles::Stamp,
    deadline: Instant,
}

impl Session<'_> {
    fn current(&self) -> bool {
        let startup = self.app.state::<crate::startup::StartupCoordinator>();
        let vault = self.app.state::<crate::DesktopVaultState>();
        let root = Path::new(self.root);
        Instant::now() < self.deadline
            && startup.is_local()
            && startup.current_phase() == crate::startup::StartupPhase::LimitedMode
            && !startup.validation_failed()
            && startup.require_selected_root(root).is_ok()
            && self.generation == 0
            && self.state.generation.load(Ordering::SeqCst) == self.generation
            && !self.state.suspended.load(Ordering::SeqCst)
            && vault.lock_epoch.load(Ordering::SeqCst) == self.epoch
            && vault.unlocked.try_lock().is_ok_and(|v| *v)
            && vault
                .vault_root
                .try_lock()
                .is_ok_and(|v| Path::new(v.as_str()) == root)
            && self.state.active.try_lock().is_ok_and(|v| v.is_none())
            && self
                .state
                .start_report
                .try_lock()
                .is_ok_and(|v| v.is_none())
            && !dual::private_lane_busy(self.state)
            && training_defer_reason().is_none()
            && self
                .app
                .state::<crate::harness_bridge::HarnessRunRegistry>()
                .active_count()
                == 0
            && roles::stamp(root, &root.join("manifest.json")).as_ref() == Some(&self.manifest)
    }

    // Never carry a synchronous lock over a yield. In particular, lock/stop
    // during a long model hash must veto the eventual spawn.
    fn guarded<T>(&self, action: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let admission = self
            .state
            .startup_cancel
            .try_lock()
            .map_err(|_| "Startup busy")?;
        let vault = self.app.state::<crate::DesktopVaultState>();
        let authority = vault.vault.try_lock().map_err(|_| "Vault busy")?;
        if admission.is_cancelled() || authority.is_none() || !self.current() {
            return Err("Cold calibration cancelled".into());
        }
        action()
    }
}

struct Target {
    model: ModelInfo,
    file: p::LocalModelFile,
    key: String,
    weights: roles::Stamp,
    projector: Option<roles::Stamp>,
}

impl Target {
    fn unchanged(&self, root: &str) -> bool {
        let dir = Path::new(root);
        roles::stamp(dir, &self.file.path).as_ref() == Some(&self.weights)
            && roles::digest(root, &self.model.path).as_ref() == Some(&self.key)
            && match self.model.mmproj_path.as_deref() {
                None => self.projector.is_none(),
                Some(path) => {
                    self.projector.is_some()
                        && roles::stamp(dir, Path::new(path)) == self.projector
                        && roles::digest(root, path) == self.file.expected_mmproj_sha256
                }
            }
    }
}

// Selection by digest and tool compatibility only. Do not launch even a
// first probe for an isolated candidate or if history already exists.
fn cold_pair(root: &str, device: &DeviceProbe) -> Option<[Target; 2]> {
    let dir = Path::new(root);
    let records = p::load_signed_records(dir);
    if !records.candidates.is_empty() || !records.qualifications.is_empty() {
        return None;
    }
    let declared = p::local_inventory(dir);
    if declared.len() < 2 {
        return None;
    }
    let mut targets = std::collections::BTreeMap::new();
    for (model, mut file) in local_model_files(root) {
        if !roles::allowed_inventory(&model) {
            continue;
        }
        let key = roles::digest(root, &model.path)?;
        // A digest-shaped cache filename alone is not a declaration.
        let mut matching = declared.iter().filter(|entry| entry.path == file.path);
        let expected = matching.next()?.expected_sha256.as_deref()?;
        if matching.next().is_some() || !expected.eq_ignore_ascii_case(&key) {
            return None;
        }
        if p::smoke_evidence(dir, &key, device).is_some() {
            return None;
        }
        let weights = roles::stamp(dir, &file.path)?;
        file.expected_sha256 = Some(key.clone());
        let projector = if let Some(path) = model.mmproj_path.as_deref() {
            file.expected_mmproj_sha256 = Some(roles::digest(root, path)?);
            Some(roles::stamp(dir, Path::new(path))?)
        } else {
            None
        };
        targets.entry(key.clone()).or_insert(Target {
            model,
            file,
            key,
            weights,
            projector,
        });
    }
    let (tools, other): (Vec<_>, Vec<_>) = targets
        .into_values()
        .partition(|t| t.model.tool_capable == Some(true));
    let mut pair = if tools.len() >= 2 { tools } else { other }.into_iter();
    Some([pair.next()?, pair.next()?])
}

pub(super) struct Guard<'a> {
    session: &'a Session<'a>,
    target: &'a Target,
    need: u64,
    context: u32,
}

impl Guard<'_> {
    pub(super) fn current(&self) -> bool {
        self.session.current()
    }

    pub(super) fn spawn<T>(
        &self,
        granted: u32,
        start: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        if granted != self.context || !self.target.unchanged(self.session.root) {
            return Err("Cold calibration artifact or grant changed".into());
        }
        self.session.guarded(|| {
            if !enough(
                self.need,
                available_memory().ok().map(|(_, ram)| ram),
                available_commit_bytes(),
            ) {
                return Err("Cold calibration headroom unavailable".into());
            }
            start()
        })
    }
}

async fn measure(
    session: &Session<'_>,
    target: &Target,
    device: &DeviceProbe,
) -> Option<p::SmokeEvidence> {
    session.guarded(|| Ok(())).ok()?;
    let root = session.root;
    let cancel = session.state.startup_cancel.try_lock().ok()?.clone();
    let mut config = get_model_config();
    if !base_only(&config) || !target.unchanged(root) {
        return None;
    }
    config.model_path = target.model.path.clone();
    config.mmproj_path = target.model.mmproj_path.clone();
    config.context_size = config.context_size.min(target.model.context_length);
    let manager = ModelManager::new_with_inference_gate(session.state.smartvm_activity_gate());
    let backend = resolve_backend(&config, &manager, root).ok()?;
    let report = local_decision(
        root,
        &target.file,
        &config,
        backend == AccelerationBackend::Cuda,
    )
    .await;
    let need = report.required_available_bytes?;
    config.context_size = report.context_tokens;
    let (total, ram) = available_memory().ok()?;
    if !report.hash_verified
        || !report.outcome.allows_load()
        || report.expected_sha256.as_ref() != Some(&target.key)
        || report.state != p::LocalState::Unknown
        || report.decision.is_some()
        || report.smoke.is_some()
        || report.kv_estimate_bytes.is_none()
        || !(512..=target.model.context_length).contains(&config.context_size)
        || !admit_model_detailed(&target.model, &config, total).fits
        || !enough(need, Some(ram), available_commit_bytes())
        || !session.current()
    {
        return None;
    }
    verify_projection_hash(
        Some(&target.model),
        &config,
        root,
        target.file.expected_mmproj_sha256.as_deref(),
        &cancel,
    )
    .ok()?;
    manager.set_backend(backend);
    let guard = Guard {
        session,
        target,
        need,
        context: config.context_size,
    };
    // This fresh manager owns its own kill-on-close job. Early return,
    // timeout or a dropped selection future also drops the private child.
    let port = manager
        .start_server_guarded(
            &config,
            root,
            &cancel,
            Some(&target.key),
            None,
            Some(&guard),
            true,
        )
        .await
        .ok()?;
    let identity = manager.live_verified_server_identity().ok()?;
    let key = manager.loopback_api_key().filter(|s| !s.is_empty())?;
    if port == 0
        || identity.port != port
        || identity.model_id.trim().is_empty()
        || !identity.model_sha256.eq_ignore_ascii_case(&target.key)
        || manager.granted_context() != Some(config.context_size)
        || !session.current()
    {
        return None;
    }
    let smoke = p::inference_smoke(port, &identity.model_id, Duration::from_secs(30), &key);
    tokio::pin!(smoke);
    let (tokens, ms, chars) = loop {
        tokio::select! {
            result = &mut smoke => break result.ok()?,
            _ = tokio::time::sleep(Duration::from_millis(150)) => {
                if cancel.is_cancelled() || !session.current() { return None; }
            }
        }
    };
    let alive = manager.live_verified_server_identity().ok()?;
    manager.stop_server().ok()?;
    if alive.pid != identity.pid
        || alive.port != port
        || alive.model_id != identity.model_id
        || alive.model_sha256 != identity.model_sha256
        || !session.current()
        || !target.unchanged(root)
    {
        return None;
    }
    let evidence = p::SmokeEvidence {
        schema_version: 1,
        sha256: target.key.clone(),
        generated_tokens: tokens,
        generation_ms: ms,
        content_chars: chars,
        captured_at_ms: now_ms(),
        os: device.os.measured()?.clone(),
        total_ram_bytes: *device.total_ram_bytes.measured()?,
    };
    // The legacy smoke substitutes 1 for missing usage. Never persist it.
    roles::smoke_valid(&evidence, now_ms()).then_some(evidence)
}

async fn run(
    app: &tauri::AppHandle,
    state: &ModelManagerState,
    root: &str,
    generation: u64,
) -> Option<()> {
    let _writer = state.smartvm_activity_gate().try_write_owned().ok()?;
    let lane = state.manager.try_lock().ok()?;
    if lane.is_some() || available_commit_bytes().is_none() {
        return None;
    }
    let dir = Path::new(root);
    let session = Session {
        app,
        state,
        root,
        generation,
        epoch: app
            .state::<crate::DesktopVaultState>()
            .lock_epoch
            .load(Ordering::SeqCst),
        manifest: roles::stamp(dir, &dir.join("manifest.json"))?,
        deadline: Instant::now() + Duration::from_secs(180),
    };
    session.guarded(|| Ok(())).ok()?;
    let device = probe(dir).await;
    device.total_ram_bytes.measured()?;
    device.os.measured()?;
    let targets = cold_pair(root, &device)?;
    let first = measure(&session, &targets[0], &device).await?;
    let second = measure(&session, &targets[1], &device).await?;
    // Never manufacture a pair from a partial measurement. Existing smoke
    // storage is atomic per digest, not transactional across two files.
    for (target, row) in targets.iter().zip([first, second]) {
        if !target.unchanged(root) || p::smoke_evidence(dir, &row.sha256, &device).is_some() {
            return None;
        }
        session.guarded(|| p::record_smoke(dir, &row)).ok()?;
        if p::smoke_evidence(dir, &row.sha256, &device)? != row {
            return None;
        }
    }
    Some(())
}

pub(super) async fn once(
    app: &tauri::AppHandle,
    state: &ModelManagerState,
    root: &str,
    generation: u64,
) {
    if !claim(
        &CLAIMED,
        dual::enabled(),
        std::env::var("UNOONE_CALIBRATE_LOCAL09").ok().as_deref(),
    ) {
        return;
    }
    let result =
        tokio::time::timeout(Duration::from_secs(180), run(app, state, root, generation)).await;
    crate::boot_trace::mark_detail(
        "local cold calibration",
        if matches!(result, Ok(Some(()))) {
            "two samples verified"
        } else {
            "skipped or incomplete"
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_flags_and_only_one_attempt() {
        let used = AtomicBool::new(false);
        assert!(!claim(&used, false, Some("1")));
        assert!(!claim(&used, true, None));
        assert!(!claim(&used, true, Some("true")));
        assert!(claim(&used, true, Some("1")));
        assert!(!claim(&used, true, Some("1")));
    }
    #[test]
    fn missing_or_insufficient_live_resources_refuse() {
        let n = p::LOCAL_AVAILABLE_RESERVE_BYTES;
        let gib = n as f64 / 1073741824.0;
        assert!(enough(n, Some(gib), Some(n)));
        assert!(!enough(n, None, Some(n)));
        assert!(!enough(n, Some(gib), None));
        assert!(!enough(n, Some(gib), Some(n - 1)));
        assert!(!enough(n, Some(gib / 2.0), Some(n)));
    }
    #[test]
    fn no_sidecar_even_without_adapter_path() {
        let mut config = ModelConfig::default();
        assert!(base_only(&config));
        config.lora_base_sha256 = Some(String::new());
        assert!(!base_only(&config));
        config.lora_base_sha256 = None;
        config.spec_draft_model_path = Some(String::new());
        assert!(!base_only(&config));
    }
}
