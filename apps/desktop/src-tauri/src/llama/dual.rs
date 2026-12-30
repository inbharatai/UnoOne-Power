//! Experimental local residency. One published manager, at most one private
//! manager. Only the existing start lane can create a serving child.
use super::*;
use std::sync::{atomic::Ordering, Arc};

pub(super) fn enabled() -> bool {
    cfg!(windows) && std::env::var("UNOONE_DUAL_LOCAL09").as_deref() == Ok("1")
}

#[derive(Clone)]
pub(super) struct Boot {
    root: String,
    config: ModelConfig,
    generation: u64,
}

#[derive(Clone)]
struct Resident {
    manager: Arc<ModelManager>,
    report: StartReport,
}

#[derive(Default)]
pub(super) struct Residency {
    selection_epoch: u64,
    switching: bool,
    pending: Option<Boot>,
    boot: Option<Boot>,
    spare: Option<Resident>,
    candidate: Option<Arc<ModelManager>>,
}

fn slots(state: &ModelManagerState) -> std::sync::MutexGuard<'_, Residency> {
    state.dual.lock().unwrap_or_else(|e| e.into_inner())
}

// Training must not see an idle machine when only the standby survived.
// Never advertise it as LOADED: promotion still needs authenticated health.
pub(super) fn automatic_armed(state: &ModelManagerState) -> bool {
    let d = slots(state);
    d.boot.is_some()
        || d.pending.is_some()
        || d.switching
        || d.candidate.is_some()
        || d.spare.is_some()
}
pub(super) fn private_lane_busy(state: &ModelManagerState) -> bool {
    let dual = slots(state);
    dual.switching
        || dual.candidate.is_some()
        || dual
            .spare
            .as_ref()
            .is_some_and(|s| s.manager.server_identity_alive_or_pruned())
}

pub(super) fn reset(state: &ModelManagerState) {
    let old = {
        let mut slot = slots(state);
        let old = std::mem::take(&mut *slot);
        slot.selection_epoch = old.selection_epoch.wrapping_add(1);
        old
    };
    if let Some(spare) = old.spare {
        let _ = spare.manager.stop_server();
    }
    if let Some(candidate) = old.candidate {
        let _ = candidate.stop_server();
    }
}

fn current(state: &ModelManagerState, generation: u64) -> bool {
    generation == state.generation.load(Ordering::SeqCst) && !state.suspended.load(Ordering::SeqCst)
}

fn base_only(config: &ModelConfig) -> bool {
    config.lora_adapter_path.is_none()
        && config.lora_adapter_sha256.is_none()
        && config.lora_base_sha256.is_none()
}

pub(super) fn selection_ticket(state: &ModelManagerState) -> Option<u64> {
    if !enabled() {
        return None;
    }
    let mut d = slots(state);
    if d.boot.is_some() || d.switching || d.candidate.is_some() {
        return None;
    }
    d.pending = None;
    d.selection_epoch = d.selection_epoch.wrapping_add(1);
    Some(d.selection_epoch)
}
pub(super) fn selection_current(state: &ModelManagerState, n: u64) -> bool {
    let d = slots(state);
    d.selection_epoch == n && d.boot.is_none()
}
pub(super) fn remember_selection(
    state: &ModelManagerState,
    generation: u64,
    root: &str,
    config: &ModelConfig,
    n: u64,
) -> Result<(), String> {
    let mut dual = slots(state);
    if !enabled()
        || !base_only(config)
        || !current(state, generation)
        || dual.boot.is_some()
        || dual.selection_epoch != n
    {
        return Err("Role choice expired".into());
    }
    dual.pending = Some(Boot {
        root: root.to_owned(),
        config: config.clone(),
        generation,
    });
    Ok(())
}
fn same_path(root: &str, declared: &str, path: &str) -> bool {
    declared == path || model_cache_alias(root, declared, path)
}

// One-shot ticket. A manual start (including a no-op reload) takes ownership
// back from the planner. The renderer can change only the verified cache alias.
pub(super) fn begin_start(
    state: &ModelManagerState,
    root: &str,
    config: &ModelConfig,
) -> Option<Boot> {
    if !enabled() {
        return None;
    }
    consume_selection(state, root, config)
}

fn consume_selection(state: &ModelManagerState, root: &str, config: &ModelConfig) -> Option<Boot> {
    let old = {
        let mut slot = slots(state);
        let old = std::mem::take(&mut *slot);
        slot.selection_epoch = old.selection_epoch.wrapping_add(1);
        old
    };
    if let Some(spare) = old.spare {
        let _ = spare.manager.stop_server();
    }
    if let Some(candidate) = old.candidate {
        let _ = candidate.stop_server();
    }
    let boot = old.pending?;
    if !current(state, boot.generation)
        || boot.root != root
        || !base_only(config)
        || !same_path(root, &boot.config.model_path, &config.model_path)
        || state
            .active
            .lock()
            .ok()?
            .as_ref()
            .is_some_and(|m| m.server_identity_alive_or_pruned())
    {
        return None;
    }
    let mut requested = config.clone();
    requested.model_path = boot.config.model_path.clone();
    (requested == boot.config).then_some(boot)
}

pub(super) fn bind_healthy_start(state: &ModelManagerState, boot: Boot, actual: &ModelConfig) {
    let mut dual = slots(state);
    if current(state, boot.generation)
        && base_only(actual)
        && same_path(&boot.root, &boot.config.model_path, &actual.model_path)
    {
        dual.boot = Some(boot);
    }
}

fn headroom() -> bool {
    reserve_available(
        available_memory().ok().map(|(_, gib)| gib),
        available_commit_bytes(),
        crate::provisioning::LOCAL_AVAILABLE_RESERVE_BYTES,
    )
}

fn reserve_available(physical_gib: Option<f64>, commit: Option<u64>, reserve: u64) -> bool {
    physical_gib.is_some_and(|gib| gib * 1073741824.0 >= reserve as f64)
        && commit.is_some_and(|bytes| bytes >= reserve)
}

impl Resident {
    fn snapshot(state: &ModelManagerState, manager: &Option<Arc<ModelManager>>) -> Option<Self> {
        let report = state.start_report.lock().ok()?.clone()?;
        if !base_only(&report.started_config) {
            return None;
        }
        Some(Self {
            manager: manager.clone()?,
            report,
        })
    }

    async fn verified_port(&self, root: &str) -> Result<u16, String> {
        let identity = self.manager.live_verified_server_identity()?;
        let key = self
            .manager
            .loopback_api_key()
            .filter(|k| !k.is_empty())
            .ok_or("Missing local serving key")?;
        if !ModelManager::read_manifest_model_hash(root, &self.report.started_model_path)
            .is_some_and(|hash| hash.eq_ignore_ascii_case(&identity.model_sha256))
        {
            return Err("Resident no longer matches its declared digest".into());
        }
        let checked = ModelManager::verify_server_identity(
            identity.port,
            &self.report.started_model_path,
            root,
            Some(identity.model_sha256.clone()),
            &key,
        )
        .await?;
        role_health::verify(&checked, self.report.started_context, &key).await?;
        if checked.model_id != identity.model_id
            || !checked
                .model_sha256
                .eq_ignore_ascii_case(&identity.model_sha256)
            || self.manager.granted_context() != Some(self.report.started_context)
            || !self.manager.server_identity_alive_or_pruned()
        {
            return Err("Resident model identity or context changed".into());
        }
        Ok(identity.port)
    }
}

// Keeping the write lease in this type ensures the inner start cannot bypass
// the shared SmartVM/inference lock when called for a role change.
pub(super) struct Transition<'a> {
    _lease: &'a tokio::sync::OwnedRwLockWriteGuard<()>,
    boot: Boot,
    pub(super) required: u32,
    expected: String,
    rollback: Option<ModelConfig>,
    pressure: Mutex<Option<u64>>,
    lock_epoch: u64,
}

impl Transition<'_> {
    pub(super) fn check(
        &self,
        app: &tauri::AppHandle,
        state: &ModelManagerState,
    ) -> Result<(), String> {
        let vault = app.state::<crate::DesktopVaultState>();
        if !vault.is_unlocked_mirror()
            || vault.lock_epoch.load(Ordering::SeqCst) != self.lock_epoch
            || !current(state, self.boot.generation)
            || slots(state).boot.is_none()
            || !app.state::<crate::startup::StartupCoordinator>().is_local()
        {
            return Err("Local task transition was cancelled".into());
        }
        app.state::<crate::startup::StartupCoordinator>()
            .require_selected_root(Path::new(&self.boot.root))?;
        if let Some(reason) = training_defer_reason() {
            return Err(reason.into());
        }
        let registry = app.state::<crate::harness_bridge::HarnessRunRegistry>();
        if !(if self.rollback.is_some() {
            registry.task_setup_owns_lane()
        } else {
            registry.task_setup_is_current()
        }) {
            return Err("Another harness run owns the serving model".into());
        }
        Ok(())
    }

    // Hold the same startup mutex as suspend and the vault authority (not
    // just its mirror) across the synchronous point of no return. Do not
    // wait for a busy vault, nor hold either lock over an await.
    pub(super) fn guarded<T>(
        &self,
        app: &tauri::AppHandle,
        state: &ModelManagerState,
        apply: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let admission = state
            .startup_cancel
            .lock()
            .map_err(|_| "Cancellation lock failed")?;
        let vault = app.state::<crate::DesktopVaultState>();
        let authority = vault.vault.try_lock().map_err(|_| "Vault is busy")?;
        let startup = app.state::<crate::startup::StartupCoordinator>();
        if admission.is_cancelled()
            || authority.is_none()
            || startup.validation_failed()
            || !matches!(
                startup.current_phase(),
                crate::startup::StartupPhase::Ready | crate::startup::StartupPhase::LimitedMode
            )
        {
            return Err("Task transition cancelled".into());
        }
        self.check(app, state)?;
        apply()
    }

    pub(super) fn verify_request(
        &self,
        model: &ModelInfo,
        digest: Option<&str>,
        config: &ModelConfig,
    ) -> Result<(), String> {
        if !model.available
            || !crate::roles::allowed_inventory(model)
            || !base_only(config)
            || config.mmproj_path != model.mmproj_path
            || config.context_size < self.required
            || !digest.is_some_and(|d| d.eq_ignore_ascii_case(&self.expected))
        {
            return Err("Task model no longer matches measured inventory".into());
        }
        Ok(())
    }

    // Refused alone includes bad digests, missing projectors, malformed KV
    // and signed policy failures. Never infer pressure from an error string.
    pub(super) fn require_retryable(
        &self,
        report: &crate::provisioning::LocalModelReport,
    ) -> Result<(), String> {
        if self.rollback.is_some()
            || report.outcome != crate::provisioning::LocalOutcome::Refused
            || !report.hash_verified
            || report.decision.is_some()
            || report.context_tokens < self.required
            || !report
                .expected_sha256
                .as_deref()
                .is_some_and(|d| d.eq_ignore_ascii_case(&self.expected))
            || !resource_pressure(
                report.required_available_bytes,
                report.available_ram_bytes,
                available_commit_bytes(),
            )
        {
            return Err("Task model failed admission; not a recoverable overlap refusal".into());
        }
        Ok(())
    }

    // Set only when every useful rung was refused for resource pressure.
    pub(super) fn record_pressure(&self, minimum: Option<u64>) {
        if let Ok(mut pressure) = self.pressure.lock() {
            *pressure = minimum;
        }
    }

    // Recheck the actual launch budget after the potentially long hash.
    pub(super) fn verify_spawn(&self, need: Option<u64>, granted: u32) -> Result<(), String> {
        let need = need
            .filter(|n| *n > 0)
            .ok_or("Missing task memory estimate")?;
        if !grant_matches(self.required, granted, self.rollback.is_some())
            || !reserve_available(
                available_memory().ok().map(|(_, gib)| gib),
                available_commit_bytes(),
                need,
            )
        {
            return Err("Task grant or live headroom changed before spawn".into());
        }
        Ok(())
    }

    pub(super) fn track_candidate(
        &self,
        app: &tauri::AppHandle,
        state: &ModelManagerState,
        manager: &Arc<ModelManager>,
        config: &ModelConfig,
        local: bool,
    ) -> Result<(), String> {
        self.check(app, state)?;
        let mut dual = slots(state);
        if !local
            || !base_only(config)
            || config.context_size < self.required
            || self.rollback.as_ref().is_some_and(|old| old != config)
            || !headroom()
            || dual.spare.is_some()
            || dual.candidate.is_some()
            || !current(state, self.boot.generation)
        {
            return Err("Task candidate cannot be admitted in this session".into());
        }
        dual.candidate = Some(manager.clone());
        Ok(())
    }

    pub(super) async fn promote(
        &self,
        app: &tauri::AppHandle,
        state: &ModelManagerState,
        active: &mut Option<Arc<ModelManager>>,
        manager: Arc<ModelManager>,
        mut report: StartReport,
    ) -> Result<u16, String> {
        let granted = manager
            .granted_context()
            .ok_or("No verified task context")?;
        if !grant_matches(self.required, granted, self.rollback.is_some()) {
            return Err("Granted task model context is too short".into());
        }
        report.started_context = granted;
        report.started_config = reported_serving_config(&report.started_config, granted);
        let next = Resident { manager, report };
        let port = next.verified_port(&self.boot.root).await?;
        let prior = Resident::snapshot(state, active);
        self.publish(app, state, active, next, port, prior)?;
        Ok(port)
    }

    fn publish(
        &self,
        app: &tauri::AppHandle,
        state: &ModelManagerState,
        active: &mut Option<Arc<ModelManager>>,
        next: Resident,
        port: u16,
        prior: Option<Resident>,
    ) -> Result<(), String> {
        self.check(app, state)?;
        let keep = headroom()
            && prior
                .as_ref()
                .is_some_and(|p| p.manager.server_identity_alive_or_pruned());
        self.guarded(app, state, || {
            let mut dual = slots(state);
            let mut live = state
                .active
                .lock()
                .map_err(|_| "Active model lock failed")?;
            let mut endpoint = state.server_port.lock().map_err(|_| "Port lock failed")?;
            let mut report = state
                .start_report
                .lock()
                .map_err(|_| "Report lock failed")?;
            dual.candidate = None;
            dual.spare = if keep { prior.clone() } else { None };
            *live = Some(next.manager.clone());
            *active = Some(next.manager);
            *endpoint = port;
            *report = Some(next.report);
            if dual.switching || prior.is_none() {
                app.state::<crate::startup::StartupCoordinator>()
                    .set_phase(crate::startup::StartupPhase::Ready);
            }
            if !keep {
                if let Some(old) = prior {
                    let _ = old.manager.stop_server();
                }
            }
            crate::boot_trace::mark_detail(
                "task role promoted",
                if keep {
                    "dual resident"
                } else {
                    "single resident"
                },
            );
            Ok(())
        })
    }

    async fn start(
        &self,
        app: &tauri::AppHandle,
        state: &ModelManagerState,
        config: ModelConfig,
    ) -> Result<(), String> {
        let _pending = PendingStart(state);
        start_model_server_inner(
            config,
            self.boot.root.clone(),
            app.clone(),
            app.state(),
            app.state(),
            app.state(),
            false,
            Some(self),
        )
        .await
        .map(|_| ())
    }
}

// A dropped task future must not strand a privately owned child in state.
struct PendingStart<'a>(&'a ModelManagerState);
impl Drop for PendingStart<'_> {
    fn drop(&mut self) {
        let failed = slots(self.0).candidate.take();
        if let Some(failed) = failed {
            let _ = failed.stop_server();
        }
    }
}

fn evict_spare(state: &ModelManagerState) -> Result<(), String> {
    // Keep ownership on stop failure. A later attempt must reap this
    // child before it can claim the private slot for another candidate.
    let mut dual = slots(state);
    if let Some(old) = dual.spare.as_ref() {
        old.manager.stop_server()?;
        dual.spare = None;
    }
    Ok(())
}

pub(crate) async fn ensure_task_role(
    app: &tauri::AppHandle,
    complex: bool,
    required_context: u32,
) -> Result<(), String> {
    if !enabled() {
        return Ok(());
    }
    let state = app.state::<ModelManagerState>();
    let startup = app.state::<crate::startup::StartupCoordinator>();
    if !startup.is_local() || slots(&state).boot.is_none() {
        return Ok(());
    }
    let lease = state
        .smartvm_activity_gate()
        .try_write_owned()
        .map_err(|_| "Inference or SmartVM is busy")?;
    let Some(boot) = slots(&state).boot.clone() else {
        return Ok(());
    };
    startup.require_selected_root(Path::new(&boot.root))?;
    let mut task = Transition {
        expected: String::new(),
        rollback: None,
        pressure: Mutex::new(None),
        _lease: &lease,
        boot: boot.clone(),
        required: required_context,
        lock_epoch: app
            .state::<crate::DesktopVaultState>()
            .lock_epoch
            .load(Ordering::SeqCst),
    };
    task.check(app, &state)?;
    let mut active = state
        .manager
        .try_lock()
        .map_err(|_| "Model manager is busy")?;
    let resident = Resident::snapshot(&state, &active).ok_or("Missing automatic serving report")?;
    if resident.manager.get_status() == ModelStatus::Generating {
        return Err("Model is generating".into());
    }
    let spare = slots(&state).spare.clone();
    let health = resident.verified_port(&boot.root).await;
    task.check(app, &state)?;
    if let Err(error) = health {
        let Some(other) = spare else {
            return Err(error);
        };
        let port = other.verified_port(&boot.root).await?;
        let covers = other.report.started_context >= required_context;
        task.publish(app, &state, &mut active, other, port, None)?;
        let _ = resident.manager.stop_server();
        return if covers {
            Ok(())
        } else {
            Err("Recovered resident context is too short".into())
        };
    }
    let inventory: Vec<_> = local_model_files(&boot.root)
        .into_iter()
        .filter(|(model, file)| {
            model.available
                && crate::roles::allowed_inventory(model)
                && file.expected_sha256.is_some()
        })
        .map(|(model, _)| model)
        .collect();
    let desired = crate::roles::select_task_path(
        &inventory,
        &boot.config.model_path,
        complex,
        required_context,
    );
    let target = desired
        .as_ref()
        .and_then(|path| inventory.iter().find(|m| &m.path == path));
    if let Some(other) = spare {
        if (target
            .is_some_and(|m| same_path(&boot.root, &m.path, &other.report.started_model_path))
            || (target.is_some() && resident.report.started_context < required_context))
            && other.report.started_context >= required_context
        {
            if let Ok(port) = other.verified_port(&boot.root).await {
                return task.publish(app, &state, &mut active, other, port, Some(resident));
            }
            evict_spare(&state)?;
        } else if !headroom() || !other.manager.server_identity_alive_or_pruned() {
            evict_spare(&state)?;
        }
    }
    let keep_current = || {
        if resident.report.started_context >= required_context {
            Ok(())
        } else {
            Err(String::from(
                "Neither admitted model has enough current context for the request",
            ))
        }
    };
    let Some(target) = target else {
        return keep_current();
    };
    if same_path(
        &boot.root,
        &target.path,
        &resident.report.started_model_path,
    ) {
        return keep_current();
    }
    let Some(config) = crate::roles::config_for(&target.path) else {
        return keep_current();
    };
    if config.model_path != target.path {
        return Err("Role configuration path changed".into());
    }
    task.expected = ModelManager::read_manifest_model_hash(&boot.root, &target.path)
        .ok_or("Missing role digest")?;
    // Never attempt a third child. First try normal live admission with
    // the serving model still charged against RAM.
    evict_spare(&state)?;
    drop(active);
    let Err(error) = task.start(app, &state, config.clone()).await else {
        return Ok(());
    };
    task.check(app, &state)?;
    let mut active = state
        .manager
        .try_lock()
        .map_err(|_| "Model manager is busy")?;
    if !(*active)
        .as_ref()
        .is_some_and(|m| Arc::ptr_eq(m, &resident.manager))
    {
        return Err(error);
    }
    let covers = resident.report.started_context >= required_context;
    let pressure = task.pressure.lock().ok().and_then(|mut p| p.take());
    let prior = resident
        .manager
        .live_verified_server_identity()?
        .model_sha256;
    if let Some(need) = pressure {
        let released = task
            .release_for_retry(
                app,
                &state,
                &mut active,
                &resident,
                &prior,
                target,
                &config,
                need,
            )
            .await;
        match released {
            Ok(_gap) => {
                drop(active);
                crate::boot_trace::mark_detail(
                    "task role sequential",
                    "resident released; re-admitting",
                );
                let Err(failure) = task.start(app, &state, config).await else {
                    return Ok(());
                };
                // The failed candidate is gone. Restore only the verified
                // prior bytes, cache settings and actual grant. Re-admit even
                // for rollback; do not recursively acquire the writer.
                let old = resident.report.started_config;
                task.required = resident.report.started_context;
                task.expected = prior;
                task.rollback = Some(old.clone());
                task.check(app, &state)?;
                task.start(app, &state, old).await.map_err(|restore| {
                    format!("Task switch failed: {failure}; rollback failed: {restore}")
                })?;
                crate::boot_trace::mark_detail("task role restored verified resident", &failure);
                return if covers { Ok(()) } else { Err(failure) };
            }
            Err(reason) => {
                crate::boot_trace::mark_detail("task sequential switch deferred", &reason)
            }
        }
    }
    if !covers {
        return Err(error);
    }
    resident.verified_port(&boot.root).await?;
    task.check(app, &state)?;
    crate::boot_trace::mark_detail("task role retained verified resident", &error);
    Ok(())
}

fn grant_matches(required: u32, granted: u32, rollback: bool) -> bool {
    granted > 0 && granted >= required && (!rollback || granted == required)
}

fn resource_pressure(need: Option<u64>, ram: Option<u64>, commit: Option<u64>) -> bool {
    matches!((need, ram, commit), (Some(n), Some(r), Some(c)) if n > r.min(c))
}

// This estimate can only veto an unload. Never give a start credit for
// memory that might be freed: it has to pass live admission after release.
fn release_plausible(need: u64, former_need: u64, ram: u64, commit: u64) -> bool {
    let reserve = crate::provisioning::LOCAL_AVAILABLE_RESERVE_BYTES;
    let free = ram.min(commit);
    free >= reserve && need > free && need - free <= former_need.saturating_sub(reserve)
}

// Until publication the lane is busy but not serving. Dropping the future
// leaves an honest empty lane, never a stale port or a deferred restart.
struct Gap<'a>(&'a ModelManagerState);
impl Drop for Gap<'_> {
    fn drop(&mut self) {
        let mut dual = slots(self.0);
        dual.switching = false;
        if !self.0.active.lock().is_ok_and(|active| active.is_some()) {
            dual.boot = None;
        }
    }
}

impl Transition<'_> {
    async fn release_for_retry<'a>(
        &self,
        app: &tauri::AppHandle,
        state: &'a ModelManagerState,
        active: &mut Option<Arc<ModelManager>>,
        resident: &Resident,
        prior: &str,
        target: &ModelInfo,
        config: &ModelConfig,
        need: u64,
    ) -> Result<Gap<'a>, String> {
        let root = &self.boot.root;
        let old = &resident.report.started_config;
        let (model, file) = local_model_files(root)
            .into_iter()
            .find(|(m, _)| same_path(root, &m.path, &old.model_path))
            .ok_or("Former role missing")?;
        if !crate::roles::allowed_inventory(&model)
            || crate::roles::config_for(&model.path).is_none()
            || old.mmproj_path != model.mmproj_path
            || old.context_size != resident.report.started_context
            || !file
                .expected_sha256
                .as_deref()
                .is_some_and(|d| prior.eq_ignore_ascii_case(d))
            || prior.eq_ignore_ascii_case(&self.expected)
        {
            return Err("Former role cannot be restored".into());
        }
        let previous = local_decision(
            root,
            &file,
            old,
            matches!(
                resident.manager.current_backend(),
                AccelerationBackend::Cuda
            ),
        )
        .await;
        let former_need = previous
            .required_available_bytes
            .ok_or("Former resource estimate missing")?;
        if !previous.hash_verified
            || previous.context_tokens != old.context_size
            || (!previous.outcome.allows_load()
                && (previous.decision.is_some()
                    || previous.outcome != crate::provisioning::LocalOutcome::Refused))
        {
            return Err("Former role no longer verified".into());
        }
        // Admission may have used a digest marker. Before disrupting a live
        // server verify the actual bytes of both launch paths (including a
        // possible host-cache alias), both projectors, runtimes and total fit.
        let cancel = state
            .startup_cancel
            .lock()
            .map_err(|_| "Cancellation lock failed")?
            .clone();
        let (total, _) = available_memory()?;
        for (m, c, expected) in [
            (target, config, self.expected.as_str()),
            (&model, old, prior),
        ] {
            self.check(app, state)?;
            let backend = resolve_backend(c, &resident.manager, root)?;
            if !admit_model_detailed(m, c, total).fits
                || resident
                    .manager
                    .get_llama_binary_path(root, &backend)
                    .is_none()
                || !ModelManager::sha256_file_cancellable(Path::new(&c.model_path), Some(&cancel))?
                    .eq_ignore_ascii_case(expected)
            {
                return Err("Role preflight failed".into());
            }
            verify_projection_hash(Some(m), c, root, None, &cancel)?;
        }
        resident.verified_port(root).await?;
        let startup = app.state::<crate::startup::StartupCoordinator>();
        if crate::roles::config_for(&target.path).as_ref() != Some(config)
            || crate::roles::config_for(&model.path).is_none()
        {
            return Err("Role evidence expired".into());
        }
        self.guarded(app, state, || {
            let mut dual = slots(state);
            let mut live = state
                .active
                .lock()
                .map_err(|_| "Active model lock failed")?;
            let mut endpoint = state.server_port.lock().map_err(|_| "Port lock failed")?;
            let mut report = state
                .start_report
                .lock()
                .map_err(|_| "Report lock failed")?;
            let (_, ram) = available_memory()?;
            let commit = available_commit_bytes().ok_or("Commit not measured")?;
            if !release_plausible(need, former_need, (ram * 1073741824.0) as u64, commit)
                || dual.spare.is_some()
                || dual.candidate.is_some()
                || dual.switching
                || startup.current_phase() != crate::startup::StartupPhase::Ready
                || !live
                    .as_ref()
                    .is_some_and(|m| Arc::ptr_eq(m, &resident.manager))
                || resident.manager.get_status() != ModelStatus::Loaded
            {
                return Err("No safe sequential handoff".into());
            }
            resident.manager.stop_server()?;
            *active = None;
            *live = None;
            *endpoint = 0;
            *report = None;
            dual.switching = true;
            startup.set_phase(crate::startup::StartupPhase::LimitedMode);
            Ok(Gap(state))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(state: &ModelManagerState) -> ModelConfig {
        let config = ModelConfig {
            model_path: "declared.gguf".into(),
            ..ModelConfig::default()
        };
        slots(state).pending = Some(Boot {
            config: config.clone(),
            generation: 0,
            root: "local".into(),
        });
        config
    }

    #[test]
    fn initial_selection_is_single_use_and_manual_reload_disarms() {
        let state = ModelManagerState::new();
        let config = ticket(&state);
        let boot = consume_selection(&state, "local", &config).unwrap();
        assert!(slots(&state).boot.is_none());
        bind_healthy_start(&state, boot, &config);
        assert!(slots(&state).boot.is_some());
        assert!(consume_selection(&state, "local", &config).is_none());
        assert!(slots(&state).boot.is_none());
    }

    #[test]
    fn altered_manual_config_and_cross_root_cannot_arm() {
        let state = ModelManagerState::new();
        let mut config = ticket(&state);
        config.context_size += 1;
        assert!(consume_selection(&state, "local", &config).is_none());
        let config = ticket(&state);
        assert!(consume_selection(&state, "other", &config).is_none());
    }

    #[test]
    fn any_adapter_binding_excludes_automatic_replacement() {
        let mut config = ModelConfig::default();
        assert!(base_only(&config));
        config.lora_adapter_path = Some("adapter".into());
        assert!(!base_only(&config));
        config.lora_adapter_path = None;
        config.lora_base_sha256 = Some("base".into());
        assert!(!base_only(&config));
        config.lora_base_sha256 = None;
        config.lora_adapter_sha256 = Some("adapter".into());
        assert!(!base_only(&config));
    }

    #[test]
    fn stopped_session_cannot_rearm_from_late_health() {
        let state = ModelManagerState::new();
        let config = ticket(&state);
        let boot = consume_selection(&state, "local", &config).unwrap();
        state.generation.fetch_add(1, Ordering::SeqCst);
        bind_healthy_start(&state, boot, &config);
        assert!(slots(&state).boot.is_none());
    }

    #[test]
    fn pressure_or_unknown_commit_cannot_retain_second_model() {
        let reserve = 1 << 30;
        assert!(reserve_available(Some(1.0), Some(reserve), reserve));
        assert!(!reserve_available(Some(0.9), Some(reserve), reserve));
        assert!(!reserve_available(Some(1.0), Some(reserve - 1), reserve));
        assert!(!reserve_available(Some(2.0), None, reserve));
        assert!(!reserve_available(None, Some(reserve), reserve));
    }

    #[test]
    fn overlap_needs_positive_evidence_and_both_live_measurements() {
        assert!(resource_pressure(Some(9), Some(8), Some(20)));
        assert!(resource_pressure(Some(9), Some(20), Some(8)));
        assert!(!resource_pressure(Some(9), Some(9), Some(9)));
        // Missing required bytes: digest/projector/shape failure, not pressure.
        assert!(!resource_pressure(None, Some(1), Some(1)));
        assert!(!resource_pressure(Some(9), None, Some(8)));
        assert!(!resource_pressure(Some(9), Some(8), None));
    }

    #[test]
    fn sequential_release_vetoes_external_pressure_and_never_counts_reserve_twice() {
        let r = crate::provisioning::LOCAL_AVAILABLE_RESERVE_BYTES;
        assert!(release_plausible(8 * r, 4 * r, 5 * r, 9 * r));
        assert!(release_plausible(8 * r, 4 * r, 9 * r, 5 * r));
        assert!(!release_plausible(8 * r, 4 * r, 5 * r - 1, 9 * r));
        assert!(!release_plausible(8 * r, 12 * r, r - 1, 9 * r));
        assert!(!release_plausible(8 * r, 12 * r, 9 * r, 9 * r));
    }

    #[test]
    fn rollback_requires_original_grant_even_when_current_turn_needs_less() {
        assert!(grant_matches(4096, 8192, false));
        assert!(!grant_matches(8192, 4096, false));
        assert!(!grant_matches(8192, 4096, true));
        assert!(!grant_matches(8192, 16384, true));
        assert!(grant_matches(8192, 8192, true));
        assert!(!grant_matches(0, 0, true));
    }

    #[test]
    fn interrupted_sequential_gap_is_busy_until_drop_and_never_restarts() {
        let state = ModelManagerState::new();
        let config = ticket(&state);
        let boot = consume_selection(&state, "local", &config).unwrap();
        bind_healthy_start(&state, boot, &config);
        slots(&state).switching = true;
        let gap = Gap(&state);
        assert!(private_lane_busy(&state));
        drop(gap);
        assert!(!private_lane_busy(&state));
        assert!(slots(&state).boot.is_none());
        assert!(state.active.lock().unwrap().is_none());
        assert!(state.start_report.lock().unwrap().is_none());
    }

    #[test]
    fn teardown_releases_standby_and_forgets_boot() {
        let state = ModelManagerState::new();
        let config = ticket(&state);
        let boot = consume_selection(&state, "local", &config).unwrap();
        bind_healthy_start(&state, boot, &config);
        let manager = Arc::new(ModelManager::new());
        slots(&state).spare = Some(Resident {
            manager: manager.clone(),
            report: StartReport {
                requested_model_path: config.model_path.clone(),
                requested_context: config.context_size,
                requested_cache_type_k: None,
                requested_cache_type_v: None,
                started_model_path: config.model_path.clone(),
                started_context: config.context_size,
                started_config: config,
                fallback: false,
                note: String::new(),
                reasons: vec![],
            },
        });
        reset(&state);
        assert!(slots(&state).spare.is_none());
        assert!(slots(&state).boot.is_none());
        assert_eq!(Arc::strong_count(&manager), 1);
    }

    #[test]
    fn dropped_start_releases_private_child_reference() {
        let state = ModelManagerState::new();
        let manager = Arc::new(ModelManager::new());
        let guard = PendingStart(&state);
        slots(&state).candidate = Some(manager.clone());
        drop(guard);
        assert!(slots(&state).candidate.is_none());
        assert_eq!(Arc::strong_count(&manager), 1);
    }
}
