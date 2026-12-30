use crate::{llama, recording, DesktopVaultState};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use unoone_usb_manifest::{ValidatedPackage, ValidationFailure};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StartupPhase {
    Starting,
    WaitingForPai,
    LocalSetup,
    LocalRecovery,
    ValidatingPai,
    PaiInvalid,
    PaiConnected,
    /// The BootGate passed: identity and the declared model-serving runtime
    /// profiles are verified. The selected model/projector are checked again
    /// against their digests before spawn; the full DesktopLaunch sweep of all
    /// other required assets continues in the background.
    BootAssetsVerified,
    CheckingAssets,
    WaitingForUnlock,
    Unlocking,
    ScanningHost,
    SelectingBackend,
    StartingModel,
    VerifyingModel,
    Ready,
    LimitedMode,
    Disconnected,
    Error,
}

#[derive(Debug, Clone, Serialize)]
pub struct StartupStatus {
    pub phase: StartupPhase,
    pub vault_root: Option<String>,
    pub vault_id: Option<String>,
    pub validation_failures: Vec<ValidationFailure>,
}

pub struct StartupCoordinator {
    phase: Mutex<StartupPhase>,
    supplied_root: Mutex<Option<PathBuf>>,
    local_mode: bool,
    connected_root: Mutex<Option<PathBuf>>,
    vault_id: Mutex<Option<String>>,
    validation_failures: Mutex<Vec<ValidationFailure>>,
    /// BootGate (identity + model-serving runtime profiles) passed. Authority for
    /// `is_boot_gate_complete`; the StartupPhase remains UI display state.
    boot_gate_complete: Mutex<bool>,
    /// Full DesktopLaunch sweep completed. Authority for
    /// `is_asset_validation_complete` (the model-server gate).
    asset_sweep_complete: Mutex<bool>,
    /// Newest root ever connected, retained across disconnects so the mount
    /// monitor can re-detect a package whose volume re-presented itself
    /// after a transient device drop (self-heal).
    last_root: Mutex<Option<PathBuf>>,
}

impl StartupCoordinator {
    pub fn from_process_args() -> Self {
        let args: Vec<String> = std::env::args().collect();
        // Starter-launched processes carry --vault-root. A bare double-click
        // of the package-resident UnoOnePower.exe has no such argument, so it
        // discovers the package root by its markers (see
        // discover_package_root_from) instead of silently falling into the
        // AppData local-install root — the false-Limited trap of 2026-11-04.
        let supplied = parse_vault_root(&args).or_else(discover_package_root);
        Self::with_supplied_root(supplied)
    }

    pub fn with_supplied_root(supplied_root: Option<PathBuf>) -> Self {
        Self {
            phase: Mutex::new(StartupPhase::Starting),
            local_mode: supplied_root.is_none(),
            supplied_root: Mutex::new(supplied_root),
            connected_root: Mutex::new(None),
            vault_id: Mutex::new(None),
            validation_failures: Mutex::new(Vec::new()),
            boot_gate_complete: Mutex::new(false),
            asset_sweep_complete: Mutex::new(false),
            last_root: Mutex::new(None),
        }
    }

    pub fn accept_process_args(&self, args: &[String]) {
        // Storage choice is fixed for this process. A second invocation must not
        // switch the live vault or start legacy validation behind a local session.
        if self.local_mode || self.connected_root().is_some() {
            return;
        }
        if let Some(root) = parse_vault_root(args) {
            if let Ok(mut supplied) = self.supplied_root.lock() {
                *supplied = Some(root);
            }
            self.set_phase(StartupPhase::ValidatingPai);
        }
    }

    pub fn take_supplied_root(&self) -> Option<PathBuf> {
        self.supplied_root.lock().ok()?.clone()
    }

    pub fn is_local(&self) -> bool {
        self.local_mode
    }

    pub fn connect_local(&self, root: &Path, vault_id: &str, phase: StartupPhase) {
        if !self.local_mode {
            return;
        }
        if let Ok(mut connected) = self.connected_root.lock() {
            *connected = Some(root.to_path_buf());
        }
        if let Ok(mut id) = self.vault_id.lock() {
            *id = Some(vault_id.to_owned());
        }
        // Local identity is NOT a BootGate or runtime/model qualification.
        if let Ok(mut gate) = self.boot_gate_complete.lock() {
            *gate = false;
        }
        if let Ok(mut gate) = self.asset_sweep_complete.lock() {
            *gate = false;
        }
        self.set_phase(phase);
    }

    pub fn require_selected_root(&self, requested: &Path) -> Result<(), String> {
        if self.connected_root().as_deref() != Some(requested) {
            return Err("Vault path is not the selected installation root".into());
        }
        Ok(())
    }

    pub fn set_phase(&self, phase: StartupPhase) {
        crate::boot_trace::mark(&format!("phase -> {phase:?}"));
        if let Ok(mut current) = self.phase.lock() {
            *current = phase;
        }
    }

    /// Variant for idempotent host probes (backend/hardware detection): the
    /// probe may announce its phase only while the boot sequence is still
    /// running. A later re-probe — e.g. the Model panel listing acceleration
    /// backends while the model is already serving — must never regress
    /// READY/LIMITED back to SELECTING BACKEND, which sticks the startup
    /// pill on a false "selecting backend" forever (no code path restores
    /// READY after boot: only check_model_health does, and it runs once).
    pub fn set_phase_if_booting(&self, phase: StartupPhase) {
        if let Ok(mut current) = self.phase.lock() {
            if matches!(
                *current,
                StartupPhase::Starting
                    | StartupPhase::WaitingForPai
                    | StartupPhase::ValidatingPai
                    | StartupPhase::PaiConnected
                    | StartupPhase::BootAssetsVerified
                    | StartupPhase::CheckingAssets
                    | StartupPhase::WaitingForUnlock
                    | StartupPhase::Unlocking
                    | StartupPhase::ScanningHost
            ) {
                *current = phase;
                crate::boot_trace::mark(&format!("phase(if_booting) -> {phase:?}"));
            }
        }
    }

    pub fn connect(&self, package: &ValidatedPackage) {
        if let Ok(mut root) = self.connected_root.lock() {
            *root = Some(package.root.clone());
        }
        if let Ok(mut last_root) = self.last_root.lock() {
            *last_root = Some(package.root.clone());
        }
        if let Ok(mut vault_id) = self.vault_id.lock() {
            *vault_id = Some(package.vault_id.clone());
        }
        if let Ok(mut failures) = self.validation_failures.lock() {
            failures.clear();
        }
        // Non-regressing: when the background sweep finishes after the model
        // is already serving, the phase must stay at READY/STARTING_MODEL —
        // only the sweep-complete flag (set by full_sweep_completed) advances.
        self.set_phase_if_booting_or_recovering(StartupPhase::PaiConnected);
    }

    pub fn reject(&self, problems: Vec<ValidationFailure>) {
        if let Ok(mut failures) = self.validation_failures.lock() {
            *failures = problems;
        }
        self.set_phase(StartupPhase::PaiInvalid);
    }

    /// The current status of an already-connected (identity-validated) Pocket
    /// AI, if any. Returns None while disconnected/invalid/waiting so the
    /// caller falls through to the full detection path.
    pub fn connected_status(&self) -> Option<StartupStatus> {
        let root = self.connected_root.lock().ok()?.clone()?;
        if root.as_os_str().is_empty() {
            return None;
        }
        let phase = self
            .phase
            .lock()
            .map(|phase| *phase)
            .unwrap_or(StartupPhase::Error);
        if matches!(
            phase,
            StartupPhase::Disconnected | StartupPhase::PaiInvalid | StartupPhase::WaitingForPai
        ) {
            return None;
        }
        Some(StartupStatus {
            phase,
            vault_root: Some(root.display().to_string()),
            vault_id: self.vault_id.lock().ok().and_then(|value| value.clone()),
            validation_failures: self
                .validation_failures
                .lock()
                .map(|value| value.clone())
                .unwrap_or_default(),
        })
    }

    /// True while the background DesktopLaunch asset sweep is still running.
    pub fn is_validating_assets(&self) -> bool {
        matches!(
            self.phase
                .lock()
                .map(|phase| *phase)
                .unwrap_or(StartupPhase::Error),
            StartupPhase::CheckingAssets
        )
    }

    /// True once the background DesktopLaunch asset sweep has finished
    /// (successfully or in limited mode). This is the full-package status; the
    /// model start gate is the narrower BootGate plus selected model/runtime
    /// digest checks.
    /// Flag-based, not phase-based: host probes legally advance the phase
    /// (SELECTING_BACKEND, STARTING_MODEL…) while the sweep is still running,
    /// so the phase alone must never be read as "the full sweep completed".
    pub(crate) fn validation_failed(&self) -> bool {
        self.validation_failures
            .lock()
            .map(|failures| !failures.is_empty())
            .unwrap_or(true)
    }

    /// A bounded, human-readable summary of the EXACT assets that failed the
    /// live validation pass. The model-server gate relays this verbatim so a
    /// package-integrity failure names its files instead of only "integrity
    /// check failed" — after the 2026-11-13 TRAIN-leaf update drifted three
    /// digests and every boot screen said only "failed verification" even
    /// though the report already carried each mismatched path and reason.
    pub(crate) fn validation_failure_summary(&self) -> Option<String> {
        let failures = self.validation_failures.lock().ok()?;
        const SHOWN: usize = 5;
        if failures.is_empty() {
            return None;
        }
        let mut parts: Vec<String> = Vec::new();
        if failures.len() > SHOWN {
            parts.push(format!(
                "{} assets failed; first {} follow",
                failures.len(),
                SHOWN
            ));
        }
        parts.extend(failures.iter().take(SHOWN).map(|failure| {
            format!(
                "{}: {}",
                failure
                    .path
                    .clone()
                    .unwrap_or_else(|| "<package>".to_string()),
                failure.message
            )
        }));
        Some(parts.join(" | "))
    }

    pub fn is_asset_validation_complete(&self) -> bool {
        self.asset_sweep_complete
            .lock()
            .map(|flag| *flag)
            .unwrap_or(false)
    }

    /// The BootGate (identity + model-serving runtime profiles) has passed.
    /// This is a narrower guarantee than `is_asset_validation_complete` (the
    /// full DesktopLaunch sweep). Inference still re-hashes the selected model
    /// and projector before spawn; unrelated feature assets continue through
    /// the background full-package sweep.
    pub fn is_boot_gate_complete(&self) -> bool {
        self.boot_gate_complete
            .lock()
            .map(|flag| *flag || self.is_asset_validation_complete())
            .unwrap_or(false)
    }

    /// Announce the BootGate result from the background validation thread.
    /// Fail-closed: a failed BootGate rejects the package outright — the
    /// model must never start against binaries that failed verification.
    pub fn boot_gate_passed(&self) {
        if let Ok(mut flag) = self.boot_gate_complete.lock() {
            *flag = true;
        }
        // Announce for the UI, without regressing a phase the boot chain may
        // already have advanced past (the gate flag above is the authority).
        self.set_phase_if_booting(StartupPhase::BootAssetsVerified);
    }

    /// Announce the full DesktopLaunch sweep result from the background
    /// validation thread. This is the strong gate: from here the model may
    /// also be served straight off the drive.
    pub fn full_sweep_completed(&self) {
        if let Ok(mut flag) = self.asset_sweep_complete.lock() {
            *flag = true;
        }
        self.set_phase_if_booting_or_recovering(StartupPhase::PaiConnected);
    }

    pub fn limited(&self) {
        self.set_phase(StartupPhase::LimitedMode);
    }

    /// The root this session believes it is connected to right now (None until
    /// a package or local vault is first connected; also None after detach).
    pub fn connected_root(&self) -> Option<PathBuf> {
        self.connected_root.lock().ok()?.clone()
    }

    pub fn current_phase(&self) -> StartupPhase {
        self.phase
            .lock()
            .map(|phase| *phase)
            .unwrap_or(StartupPhase::Error)
    }

    /// Newest root ever connected, retained across disconnects. The mount
    /// monitor's self-heal re-detects the package from it when a transiently
    /// dropped volume re-presents itself.
    pub fn last_connected_root(&self) -> Option<PathBuf> {
        self.last_root.lock().ok()?.clone()
    }

    /// True while the coordinator sits in a failure state that a transient
    /// device drop can cause — and that re-validation can clear. `LimitedMode`
    /// counts only when it carries validation failures (asset-latch); a
    /// Limited state raised for llama health recovers via its own flow.
    pub fn is_recoverable_failure(&self) -> bool {
        if self.is_validating_assets() {
            return false;
        }
        match self.current_phase() {
            StartupPhase::Disconnected | StartupPhase::PaiInvalid => true,
            StartupPhase::LimitedMode => self
                .validation_failures
                .lock()
                .map(|failures| !failures.is_empty())
                .unwrap_or(false),
            _ => false,
        }
    }

    /// `set_phase_if_booting`, extended to advance out of the failure states
    /// self-heal leaves behind (`PaiInvalid`, `Disconnected`, asset-latched
    /// `LimitedMode`): without this the boot gates could pass but the
    /// user-visible phase would stay latched on the failure banner.
    pub fn set_phase_if_booting_or_recovering(&self, phase: StartupPhase) {
        if let Ok(mut current) = self.phase.lock() {
            if matches!(
                *current,
                StartupPhase::Starting
                    | StartupPhase::WaitingForPai
                    | StartupPhase::ValidatingPai
                    | StartupPhase::PaiConnected
                    | StartupPhase::BootAssetsVerified
                    | StartupPhase::CheckingAssets
                    | StartupPhase::WaitingForUnlock
                    | StartupPhase::Unlocking
                    | StartupPhase::ScanningHost
            ) || matches!(
                *current,
                StartupPhase::Disconnected | StartupPhase::PaiInvalid | StartupPhase::LimitedMode
            ) {
                *current = phase;
                crate::boot_trace::mark(&format!("phase(if_booting/recovering) -> {phase:?}"));
            }
        }
    }

    fn disconnect(&self) {
        if let Ok(mut root) = self.connected_root.lock() {
            *root = None;
        }
        if let Ok(mut vault_id) = self.vault_id.lock() {
            *vault_id = None;
        }
        // Gate flags reset with the connection: a replug re-runs the BootGate
        // and the full sweep before inference is allowed again.
        if let Ok(mut boot_gate) = self.boot_gate_complete.lock() {
            *boot_gate = false;
        }
        if let Ok(mut sweep) = self.asset_sweep_complete.lock() {
            *sweep = false;
        }
        self.set_phase(StartupPhase::Disconnected);
    }

    fn status(&self) -> StartupStatus {
        StartupStatus {
            phase: self
                .phase
                .lock()
                .map(|phase| *phase)
                .unwrap_or(StartupPhase::Error),
            vault_root: self
                .connected_root
                .lock()
                .ok()
                .and_then(|value| value.as_ref().map(|path| path.display().to_string())),
            vault_id: self.vault_id.lock().ok().and_then(|value| value.clone()),
            validation_failures: self
                .validation_failures
                .lock()
                .map(|value| value.clone())
                .unwrap_or_default(),
        }
    }
}

#[tauri::command]
pub fn get_startup_status(state: tauri::State<'_, StartupCoordinator>) -> StartupStatus {
    state.status()
}

#[tauri::command]
pub fn set_startup_limited(state: tauri::State<'_, StartupCoordinator>) {
    state.limited();
}

// DEV-ONLY since the pendrive-removal round (owner 2026-11-11): its last
// default-build caller (the USB-speed hardware probe) was removed. The release
// binary never scans removable media for a vault; only the dev-bypass unlock
// lane in main.rs keeps this.
#[cfg(feature = "dev-bypass")]
pub fn normalize_candidate_root(path: &Path) -> Option<PathBuf> {
    if path.join("manifest.json").is_file() {
        return Some(path.to_path_buf());
    }
    let nested = path.join("UNOONE");
    nested.join("manifest.json").is_file().then_some(nested)
}

pub fn start_mount_monitor(app: AppHandle) {
    thread::spawn(move || {
        let mut self_heal = SelfHealThrottle::default();
        loop {
            thread::sleep(Duration::from_secs(2));
            let state = app.state::<StartupCoordinator>();
            // Local installations do not have removable-media liveness. OS/session
            // lock and app shutdown retain their shared stop/zero-key path.
            if state.is_local() {
                continue;
            }

            // Transient-drop self-heal FIRST: this dying stick re-presents
            // its volume within seconds after an IO drop, so a sweep-latched
            // failure (or a genuine disconnect) recovers on its own as soon
            // as the package root reads again — re-validation is fail-closed
            // (a genuine integrity mismatch stays rejected). Each failed
            // cycle backs the next one off further (see `self_heal_backoff`)
            // so a long dead window does not churn the flaky volume — the
            // first cycles cost hardware reads, and hammering a weak NAND
            // region just generates more drops.
            let recoverable = state.is_recoverable_failure();
            let healthy = state.is_asset_validation_complete();
            if recoverable {
                let root = state
                    .connected_root()
                    .or_else(|| state.last_connected_root());
                if let Some(root) = root {
                    if root.join("manifest.json").is_file()
                        && self_heal.should_attempt(Instant::now(), recoverable, healthy)
                    {
                        crate::boot_trace::mark(
                            "mount monitor: package re-readable — self-heal revalidation",
                        );
                        let heal_app = app.clone();
                        thread::spawn(move || {
                            if let Err(error) = revalidate_and_connect(heal_app, root) {
                                crate::boot_trace::mark_detail(
                                    "mount monitor: self-heal failed",
                                    &error,
                                );
                            }
                        });
                    }
                }
                continue;
            }

            // Only a completed full sweep proves the recovery succeeded and
            // resets the ladder. Transitional states such as CheckingAssets
            // must retain it; resetting there collapsed every live retry back
            // to the 45-second rung and repeatedly hammered an unstable drive.
            self_heal.should_attempt(Instant::now(), recoverable, healthy);

            if let Some(root) = state.connected_root() {
                if !root.join("manifest.json").is_file() {
                    state.disconnect();
                    let _ = app.emit("pai-disconnected", root.display().to_string());
                    let cleanup_app = app.clone();
                    tauri::async_runtime::spawn(async move {
                        cleanup_after_removal(cleanup_app).await;
                    });
                }
            }
        }
    });
}

/// Base cooldown between self-heal revalidation attempts. Observed drop
/// windows are seconds long, but revalidation itself re-sweeps up to
/// `VALIDATE_TRANSIENT_ATTEMPTS` times, and each failed cycle burns a
/// full sweep's worth of reads on the volume. Consecutive failures
/// escalate the wait so a persistently failing stick is probed, not
/// hammered: 45 s → 90 → 180 → 360 → 720, then every 15 min.
pub(crate) const SELF_HEAL_COOLDOWN: Duration = Duration::from_secs(45);

#[derive(Default)]
struct SelfHealThrottle {
    attempts: u32,
    next_allowed: Option<Instant>,
}

impl SelfHealThrottle {
    /// Return true only when a recoverable failure has remained present for
    /// the current backoff interval. Validation-in-progress states preserve
    /// the ladder; only a completed full sweep resets it.
    fn should_attempt(&mut self, now: Instant, recoverable: bool, healthy: bool) -> bool {
        if healthy {
            self.attempts = 0;
            self.next_allowed = None;
            return false;
        }
        if !recoverable {
            return false;
        }

        if self.next_allowed.is_none() {
            self.next_allowed = Some(now + self_heal_backoff(self.attempts));
        }
        if now < self.next_allowed.expect("self-heal deadline initialized") {
            return false;
        }

        self.attempts = self.attempts.saturating_add(1);
        self.next_allowed = Some(now + self_heal_backoff(self.attempts));
        true
    }
}

/// Wait before heal attempt N (0-based since the last healthy boot).
/// Doubles per failed attempt up to a 15-minute cap; a healthy boot
/// resets the ladder.
pub(crate) fn self_heal_backoff(attempts: u32) -> Duration {
    const MAX: Duration = Duration::from_secs(900);
    if attempts == 0 {
        return SELF_HEAL_COOLDOWN;
    }
    SELF_HEAL_COOLDOWN
        .checked_mul(1u32 << attempts.min(5))
        .unwrap_or(MAX)
        .min(MAX)
}

/// Re-run package-identity validation and the background asset sweep for a
/// root that previously validated (the mount monitor's self-heal path).
/// Fail-closed: any final validation failure re-rejects the package.
pub(crate) fn revalidate_and_connect(app: AppHandle, root: PathBuf) -> Result<(), String> {
    if !root.join("manifest.json").is_file() {
        return Err(format!(
            "package root no longer readable: {}",
            root.display()
        ));
    }
    let state = app.state::<StartupCoordinator>();
    let report = unoone_usb_manifest::validate_package(
        &root,
        unoone_usb_manifest::ValidationScope::PackageIdentity,
    );
    let Some(package) = report.package else {
        state.reject(report.failures.clone());
        crate::boot_trace::mark("self-heal: package identity still failing");
        return Err("package identity validation failed".to_string());
    };
    crate::boot_trace::mark("self-heal: identity revalidated");
    state.connect(&package);
    state.set_phase(StartupPhase::CheckingAssets);
    crate::start_background_asset_validation(app, &root);
    Ok(())
}

async fn cleanup_after_removal(app: AppHandle) {
    // Pen drive/host storage removal: the model weights are gone with it, so
    // kill the server too (keep_model=false).
    crate::stop_desktop_work(&app, false);
    app.state::<recording::RecordingStateHolder>()
        .emergency_discard();
    app.state::<llama::ModelManagerState>()
        .emergency_stop()
        .await;
    app.state::<DesktopVaultState>().emergency_lock();
}

fn parse_vault_root(args: &[String]) -> Option<PathBuf> {
    for (index, argument) in args.iter().enumerate() {
        if argument == "--vault-root" {
            if let Some(value) = args.get(index + 1) {
                return Some(PathBuf::from(value));
            }
        }
        if let Some(value) = argument.strip_prefix("--vault-root=") {
            return Some(PathBuf::from(value));
        }
    }
    None
}

/// How many ancestors a bare launch may walk up searching for the package
/// root. The real tree needs three (WINDOWS → APPS → package root); six
/// leaves room for extra nesting without ever reaching the filesystem top.
const PACKAGE_ROOT_ANCESTOR_WALK: usize = 6;

fn looks_like_package_root(path: &Path) -> bool {
    path.join("manifest.json").is_file() && path.join("APPS").is_dir()
}

/// True when the process executable sits inside a package `APPS` tree.
/// Windows may return the same NTFS path with different casing depending on
/// how the process was launched (the live packaged path was observed as
/// `apps`), so the marker comparison must be case-insensitive. The package
/// root check below still requires both `manifest.json` and `APPS`, keeping a
/// source checkout or PowerCache copy from being mistaken for a package.
fn exe_inside_apps_tree(start: &Path) -> bool {
    let mut ancestor = start.to_path_buf();
    for _ in 0..=PACKAGE_ROOT_ANCESTOR_WALK {
        if ancestor
            .file_name()
            .map(|name| name.to_string_lossy().eq_ignore_ascii_case("APPS"))
            .unwrap_or(false)
        {
            return true;
        }
        let Some(parent) = ancestor.parent() else {
            break;
        };
        ancestor = parent.to_path_buf();
    }
    false
}

/// Package-root discovery for a bare launch (no `--vault-root`, no starter).
/// Trap fixed 2026-11-04: double-clicking `APPS\WINDOWS\UnoOnePower.exe`
/// directly fell into the AppData local-install root, where no manifest
/// model exists on disk, and showed a FALSE full-screen "Limited mode"
/// banner. The starter always supplies the true root via `--vault-root`;
/// this walk gives a bare launch inside a real package tree the same root.
/// The discovered candidate still goes through the identical
/// package-identity validation path as a starter-supplied root, so it is
/// fail-closed, and PowerCache staged copies (which sit under
/// %LOCALAPPDATA%\UnoOne\PowerCache with no package markers nearby) keep
/// local mode for the future local-install flow.
fn discover_package_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let start = exe.parent()?;
    discover_package_root_from(start)
}

/// Resolve the immutable package root used for hash-verified runtimes without
/// confusing it with the user's storage root. Local-install vaults live under
/// AppData and intentionally have no package manifest; a packaged app can
/// still locate its package by walking upward from APPS/WINDOWS.
pub(crate) fn smartvm_package_root(vault_root: &Path) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    smartvm_package_root_from(vault_root, exe_dir)
}

fn smartvm_package_root_from(vault_root: &Path, exe_dir: &Path) -> Option<PathBuf> {
    if looks_like_package_root(vault_root) {
        return std::fs::canonicalize(vault_root).ok();
    }
    discover_package_root_from(exe_dir)
}

fn discover_package_root_from(start: &Path) -> Option<PathBuf> {
    if !exe_inside_apps_tree(start) {
        return None;
    }
    let mut ancestor = start.to_path_buf();
    for _ in 0..=PACKAGE_ROOT_ANCESTOR_WALK {
        if looks_like_package_root(&ancestor) {
            return Some(ancestor);
        }
        ancestor = ancestor.parent()?.to_path_buf();
    }
    None
}

#[cfg(test)]
mod set_phase_if_booting_tests {
    use super::*;

    fn coordinator_at(phase: StartupPhase) -> StartupCoordinator {
        StartupCoordinator {
            phase: Mutex::new(phase),
            supplied_root: Mutex::new(None),
            local_mode: false,
            connected_root: Mutex::new(None),
            vault_id: Mutex::new(None),
            validation_failures: Mutex::new(Vec::new()),
            boot_gate_complete: Mutex::new(false),
            asset_sweep_complete: Mutex::new(false),
            last_root: Mutex::new(None),
        }
    }

    fn phase_of(c: &StartupCoordinator) -> StartupPhase {
        c.phase.lock().map(|p| *p).unwrap_or(StartupPhase::Error)
    }

    // Live-caught regression (2026-10-01): opening the Model panel re-ran
    // detect_acceleration, whose set_phase knocked a READY boot all the way
    // back to SELECTING_BACKEND with no path to recover.
    #[test]
    fn probe_never_regresses_ready_or_limited() {
        for finished in [StartupPhase::Ready, StartupPhase::LimitedMode] {
            let c = coordinator_at(finished);
            c.set_phase_if_booting(StartupPhase::SelectingBackend);
            assert_eq!(phase_of(&c), finished);
        }
    }

    #[test]
    fn probe_announces_phase_only_while_booting() {
        // Early boot phases: the probe still drives the pill forward.
        for booting in [
            StartupPhase::Starting,
            StartupPhase::ScanningHost,
            StartupPhase::Unlocking,
        ] {
            let c = coordinator_at(booting);
            c.set_phase_if_booting(StartupPhase::SelectingBackend);
            assert_eq!(phase_of(&c), StartupPhase::SelectingBackend);
        }

        // Already past backend selection (server starting/verifying) or
        // disconnected: the probe stays silent so it cannot overwrite a
        // more advanced boot state.
        for advanced in [
            StartupPhase::StartingModel,
            StartupPhase::VerifyingModel,
            StartupPhase::Disconnected,
        ] {
            let c = coordinator_at(advanced);
            c.set_phase_if_booting(StartupPhase::SelectingBackend);
            assert_eq!(phase_of(&c), advanced);
        }
    }
}

#[cfg(test)]
mod boot_gate_tests {
    use super::*;

    #[test]
    fn ordinary_launch_is_local_without_forging_model_authority() {
        let c = StartupCoordinator::with_supplied_root(None);
        assert!(c.is_local());
        let root = Path::new("/user/app-data/local-install");
        c.connect_local(root, "own-vault-id", StartupPhase::LocalSetup);
        assert_eq!(phase_of(&c), StartupPhase::LocalSetup);
        assert!(!c.is_boot_gate_complete());
        assert!(!c.is_asset_validation_complete());
        assert!(c.require_selected_root(root).is_ok());
        assert!(c.require_selected_root(Path::new("/other")).is_err());
        c.accept_process_args(&["app".into(), "--vault-root=/legacy".into()]);
        assert!(c.is_local());
        assert_eq!(c.connected_root().as_deref(), Some(root));
        assert!(c.take_supplied_root().is_none());
    }

    #[test]
    fn explicit_legacy_mode_keeps_root_for_retry_without_local_fallback() {
        let root = PathBuf::from("/legacy/UNOONE");
        let c = StartupCoordinator::with_supplied_root(Some(root.clone()));
        assert!(!c.is_local());
        assert_eq!(c.take_supplied_root(), Some(root.clone()));
        assert_eq!(c.take_supplied_root(), Some(root));
        c.connect_local(Path::new("/unselected"), "other", StartupPhase::LocalSetup);
        assert!(c.connected_root().is_none());
    }

    #[test]
    fn gates_start_closed() {
        let c = StartupCoordinator::with_supplied_root(None);
        assert!(!c.is_boot_gate_complete());
        assert!(!c.is_asset_validation_complete());
    }

    #[test]
    fn boot_gate_opens_before_the_full_sweep() {
        let c = StartupCoordinator::with_supplied_root(None);
        c.boot_gate_passed();
        assert!(c.is_boot_gate_complete());
        // The weaker gate must never imply the full DesktopLaunch sweep.
        assert!(!c.is_asset_validation_complete());
        // The phase is announced for the UI without regressing probes.
        assert_eq!(phase_of(&c), StartupPhase::BootAssetsVerified);
    }

    #[test]
    fn full_sweep_satisfies_both_gates() {
        let c = StartupCoordinator::with_supplied_root(None);
        c.full_sweep_completed();
        assert!(c.is_asset_validation_complete());
        assert!(c.is_boot_gate_complete());
    }

    #[test]
    fn late_sweep_end_never_regresses_a_serving_phase() {
        // The BootGate flow: model boots (phase advances past PAI_CONNECTED)
        // while the background sweep is still hashing. When it finishes, the
        // phase must not clobber the serving state.
        let c = StartupCoordinator::with_supplied_root(None);
        c.boot_gate_passed();
        c.set_phase(StartupPhase::Ready);
        c.full_sweep_completed();
        assert_eq!(phase_of(&c), StartupPhase::Ready);
        assert!(c.is_asset_validation_complete());
    }

    #[test]
    fn host_probes_do_not_forge_the_full_sweep_gate() {
        // A probe legally advances the phase mid-sweep (e.g. SELECTING_BACKEND
        // from the Model panel); the phase must NOT read back as "full sweep
        // complete" — that inference was the old phase-based gate's hole.
        let c = StartupCoordinator::with_supplied_root(None);
        c.set_phase(StartupPhase::CheckingAssets);
        c.set_phase_if_booting(StartupPhase::SelectingBackend);
        assert!(!c.is_asset_validation_complete());
    }

    fn phase_of(c: &StartupCoordinator) -> StartupPhase {
        c.phase.lock().map(|p| *p).unwrap_or(StartupPhase::Error)
    }
}

#[cfg(test)]
mod self_heal_tests {
    use super::*;

    fn coordinator_at(phase: StartupPhase) -> StartupCoordinator {
        StartupCoordinator {
            phase: Mutex::new(phase),
            supplied_root: Mutex::new(None),
            local_mode: false,
            connected_root: Mutex::new(None),
            vault_id: Mutex::new(None),
            validation_failures: Mutex::new(Vec::new()),
            boot_gate_complete: Mutex::new(false),
            asset_sweep_complete: Mutex::new(false),
            last_root: Mutex::new(None),
        }
    }

    fn phase_of(c: &StartupCoordinator) -> StartupPhase {
        c.phase.lock().map(|p| *p).unwrap_or(StartupPhase::Error)
    }

    // A transient device drop can fail the whole sweep with device IO errors;
    // the latch must be recoverable ONLY through the gate-verified transitions
    // (plain probes must stay blocked — see the 2026-10-01 regression).
    #[test]
    fn sweep_latch_recovers_through_gates() {
        let c = coordinator_at(StartupPhase::Ready);
        c.reject(Vec::new());
        assert_eq!(phase_of(&c), StartupPhase::PaiInvalid);
        assert!(c.is_recoverable_failure());

        // Plain boot probes stay latched on the failure state...
        c.set_phase_if_booting(StartupPhase::PaiConnected);
        assert_eq!(phase_of(&c), StartupPhase::PaiInvalid);

        // ...but the sweep-complete gate clears it.
        c.full_sweep_completed();
        assert_eq!(phase_of(&c), StartupPhase::PaiConnected);
        assert!(!c.is_recoverable_failure());
    }

    // The UI sets LIMITED for several reasons; only the asset-latch variant
    // (it carries validation failures) may self-heal — a llama-health Limited
    // state recovers through its own flow and must not be cleared by a sweep.
    #[test]
    fn limited_without_failures_is_not_recoverable() {
        let c = coordinator_at(StartupPhase::LimitedMode);
        assert!(!c.is_recoverable_failure());
    }

    // A persistently failing stick is probed, not hammered: each failed
    // cycle doubles the wait, capped at 15 minutes.
    #[test]
    fn self_heal_backoff_escalates_and_caps() {
        assert_eq!(self_heal_backoff(0), Duration::from_secs(45));
        assert_eq!(self_heal_backoff(1), Duration::from_secs(90));
        assert_eq!(self_heal_backoff(2), Duration::from_secs(180));
        assert_eq!(self_heal_backoff(3), Duration::from_secs(360));
        assert_eq!(self_heal_backoff(4), Duration::from_secs(720));
        assert_eq!(self_heal_backoff(5), Duration::from_secs(900));
        assert_eq!(self_heal_backoff(50), Duration::from_secs(900));
    }

    #[test]
    fn self_heal_throttle_waits_preserves_and_resets_the_ladder() {
        let start = Instant::now();
        let mut throttle = SelfHealThrottle::default();

        // The first failed boot waits instead of immediately launching a
        // second validation pass.
        assert!(!throttle.should_attempt(start, true, false));
        assert!(!throttle.should_attempt(start + Duration::from_secs(44), true, false));
        assert!(throttle.should_attempt(start + Duration::from_secs(45), true, false));

        // CheckingAssets is transitional, not proof of recovery: it must not
        // reset the counter. The next retry therefore waits the 90-second rung.
        assert!(!throttle.should_attempt(start + Duration::from_secs(46), false, false));
        assert!(!throttle.should_attempt(start + Duration::from_secs(134), true, false));
        assert!(throttle.should_attempt(start + Duration::from_secs(135), true, false));

        // A completed full sweep is the sole reset signal.
        assert!(!throttle.should_attempt(start + Duration::from_secs(136), false, true));
        assert!(!throttle.should_attempt(start + Duration::from_secs(137), true, false));
        assert!(throttle.should_attempt(start + Duration::from_secs(182), true, false));
    }

    #[test]
    fn disconnected_is_recoverable_and_keeps_last_root() {
        let c = coordinator_at(StartupPhase::Disconnected);
        *c.last_root.lock().unwrap() = Some(PathBuf::from("D:/UNOONE"));
        assert!(c.is_recoverable_failure());
        assert_eq!(c.last_connected_root(), Some(PathBuf::from("D:/UNOONE")));
        // A genuine disconnect wipes the gates but must retain the root the
        // self-heal re-detects the package from.
        c.disconnect();
        assert_eq!(c.last_connected_root(), Some(PathBuf::from("D:/UNOONE")));
        assert!(!c.is_boot_gate_complete());
    }
}

#[cfg(test)]
mod package_root_discovery_tests {
    use super::*;

    fn package_root(dir: &Path) -> PathBuf {
        let root = dir.join("UNOONE");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("manifest.json"), "{}").unwrap();
        std::fs::create_dir_all(root.join("APPS/WINDOWS")).unwrap();
        root
    }

    // The 2026-11-04 live trap: a bare double-click of
    // APPS\WINDOWS\UnoOnePower.exe must adopt the package root (the same one
    // the starter would pass via --vault-root), not fall into the AppData
    // local-install root whose missing models showed a FALSE Limited banner.
    #[test]
    fn bare_launch_inside_package_tree_adopts_package_root() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let root = package_root(dir);
        assert_eq!(
            discover_package_root_from(&root.join("APPS/WINDOWS")),
            Some(root)
        );
    }

    // A starter-launched process is unaffected: --vault-root wins over any
    // discovery, and the staged PowerCache copy keeps local mode because no
    // ancestor carries the package markers.
    #[test]
    fn powercache_staged_copy_stays_local() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let staged_dir = dir.join("LocalAppData/UnoOne/PowerCache/DEADBEEF");
        std::fs::create_dir_all(&staged_dir).unwrap();
        std::fs::write(staged_dir.join("UnoOnePower.exe"), b"stub").unwrap();
        assert_eq!(discover_package_root_from(&staged_dir), None);
    }

    // A dev `cargo run` from SOURCE keeps local mode: the lowercase `apps`
    // source directory never counts as the package `APPS` tree.
    #[test]
    fn dev_source_run_keeps_local_mode() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let root = package_root(dir);
        let exe_dir = root.join("SOURCE/apps/desktop/src-tauri/target/debug/deps");
        std::fs::create_dir_all(&exe_dir).unwrap();
        assert_eq!(discover_package_root_from(&exe_dir), None);
    }

    // Windows can present the package marker with lowercase path casing even
    // when the package was created with the canonical `APPS` directory name.
    #[test]
    fn lowercase_apps_tree_with_package_markers_qualifies() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let root = dir.join("UNOONE");
        let exe_dir = root.join("apps/windows");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(root.join("manifest.json"), "{}").unwrap();
        assert_eq!(discover_package_root_from(&exe_dir), Some(root));
    }

    // The walk is bounded: an `APPS` ancestor or package markers beyond the
    // depth budget are ignored rather than reaching the filesystem top.
    #[test]
    fn walk_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let deep = dir.join("APPS/windows/deep1/deep2/deep3/deep4/deep5/deep6/deep7/deep8");
        std::fs::create_dir_all(&deep).unwrap();
        assert_eq!(discover_package_root_from(&deep), None);
    }

    // Marker discipline: an `APPS` ancestor alone (a stray config dir) never
    // qualifies — the manifest.json + APPS marker pair must be present at a
    // walked ancestor root.
    #[test]
    fn stray_apps_ancestor_never_qualifies() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let nested = dir.join("some-legacy-dir/APPS/WINDOWS");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(discover_package_root_from(&nested), None);
    }

    // The discovered root, once adopted as the supplied root, follows the
    // exact same non-local validation path as a starter-supplied root.
    #[test]
    fn discovered_root_behaves_like_a_starter_supplied_root() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let root = package_root(dir);
        let discovered = discover_package_root_from(&root.join("APPS/WINDOWS"))
            .expect("package exe discovers its own root");
        let c = StartupCoordinator::with_supplied_root(Some(discovered));
        assert!(!c.is_local());
        assert_eq!(c.take_supplied_root(), Some(root));
    }

    #[test]
    fn smartvm_uses_verified_package_root_not_local_vault_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = package_root(dir.path());
        let local_vault = dir.path().join("AppData/local-install");
        std::fs::create_dir_all(&local_vault).unwrap();

        assert_eq!(
            smartvm_package_root_from(&local_vault, &root.join("APPS/WINDOWS")),
            Some(root.clone())
        );
        assert_eq!(
            smartvm_package_root_from(&root, &dir.path().join("PowerCache")),
            Some(std::fs::canonicalize(&root).unwrap())
        );
    }

    #[test]
    fn smartvm_has_no_package_root_for_unpackaged_local_install() {
        let dir = tempfile::tempdir().unwrap();
        let local_vault = dir.path().join("AppData/local-install");
        let exe_dir = dir.path().join("PowerCache/debug");
        std::fs::create_dir_all(&local_vault).unwrap();
        std::fs::create_dir_all(&exe_dir).unwrap();

        assert_eq!(smartvm_package_root_from(&local_vault, &exe_dir), None);
    }
}

#[cfg(test)]
mod validation_failure_summary_tests {
    use super::*;
    use unoone_usb_manifest::{ValidationFailure, ValidationFailureCode};

    fn failure(path: Option<&str>, message: &str) -> ValidationFailure {
        ValidationFailure {
            code: ValidationFailureCode::AssetHashMismatch,
            path: path.map(|value| value.to_string()),
            message: message.to_string(),
        }
    }

    #[test]
    fn empty_failures_surface_no_summary() {
        let c = StartupCoordinator::with_supplied_root(None);
        assert_eq!(c.validation_failure_summary(), None);
    }

    #[test]
    fn summary_names_the_exact_mismatched_files() {
        let c = StartupCoordinator::with_supplied_root(None);
        c.reject(vec![failure(
            Some("RUNTIMES/WINDOWS/TRAIN/trainer_worker.py"),
            "runtime-runtimes/windows/train/trainer_worker.py expected 18390 bytes, found 20549",
        )]);
        assert_eq!(
            c.validation_failure_summary(),
            Some(
                "RUNTIMES/WINDOWS/TRAIN/trainer_worker.py: runtime-runtimes/windows/train/trainer_worker.py expected 18390 bytes, found 20549"
                    .to_string()
            )
        );
    }

    #[test]
    fn many_failures_show_a_count_then_the_first_five() {
        let c = StartupCoordinator::with_supplied_root(None);
        let problems: Vec<ValidationFailure> = (0..7)
            .map(|i| failure(None, &format!("asset {} failed", i)))
            .collect();
        c.reject(problems);
        let summary = c.validation_failure_summary().expect("summary");
        assert!(summary.starts_with("7 assets failed; first 5 follow | <package>: asset 0 failed"),);
        assert!(summary.contains("asset 4 failed"));
        assert!(!summary.contains("asset 5 failed"));
    }
}
