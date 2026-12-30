//! Explicit, bounded WASI execution through UNOONE's Windows SmartVM worker.
//!
//! This is a CPU-only isolated computation lane, not a guest Windows desktop
//! or a substitute for `ISOLATED_VM`. The module bytes still pass through the
//! user's existing folder grants; the worker itself receives only stdin and
//! stdout inside a verified AppContainer and Job Object.

use crate::granted_fs::GrantedFolders;
use inbharat_harness_core::{
    Capability, CapabilitySet, ConfirmationMode, Determinism, ErrorCode, ExecutionLevel, Failure,
    FailureClass, HarnessResult, SideEffect, Tool, ToolArguments, ToolContext, ToolManifest,
    ToolOutput, Value,
};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use unoone_usb_manifest::{
    AssetKind, PocketManifest, MANIFEST_FILE, MANIFEST_SCHEMA_VERSION, MAX_PACKAGE_MANIFEST_BYTES,
    PRODUCT_ID,
};

const WORKER_RELATIVE_PATH: &str = "RUNTIMES/WINDOWS/SMARTVM/unoone-smartvm-worker.exe";
const MAX_MODULE_BYTES: usize = unoone_smartvm_controller::MAX_MODULE_BYTES;
const MAX_INPUT_BYTES: usize = unoone_smartvm_controller::MAX_INPUT_BYTES;
const MAX_PRESENTED_OUTPUT_BYTES: usize = 24 * 1024;

pub(crate) struct SmartVmWasiTool {
    manifest: ToolManifest,
    folders: GrantedFolders,
    package_root: Option<PathBuf>,
    vault_root: PathBuf,
    model_activity_gate: std::sync::Arc<tokio::sync::RwLock<()>>,
}

impl SmartVmWasiTool {
    pub(crate) fn new(
        folders: GrantedFolders,
        package_root: Option<PathBuf>,
        vault_root: &str,
        model_activity_gate: std::sync::Arc<tokio::sync::RwLock<()>>,
    ) -> Self {
        Self {
            manifest: ToolManifest {
                id: "smartvm.run_wasi".to_owned(),
                version: "0.1.0".to_owned(),
                description: "Run a user-selected .wasm module as a bounded CPU-only WASI Preview 1 computation. Reads the module only from an already granted folder, adapts worker memory/fuel to live Windows RAM and commit headroom, and requires the package-hash-verified SmartVM worker. No host files, network, desktop, shell, GPU, or VRAM are exposed. This is not a full guest OS VM. Use only when the user explicitly asks to execute a WASM module.".to_owned(),
                input_schema: r#"{"type":"object","properties":{"module_path":{"type":"string","description":"Existing .wasm file in a folder already granted to UnoOne"},"input":{"type":"string","description":"UTF-8 bytes delivered to the module's stdin; defaults to empty"}},"required":["module_path"],"additionalProperties":false}"#.to_owned(),
                output_schema: r#"{"type":"string"}"#.to_owned(),
                required_capabilities: CapabilitySet::from_slice(&[
                    Capability::FileRead,
                    Capability::ProcessSpawn,
                ]),
                // A direct user request to run one bounded WASI module is a
                // single-action L1 operation; L3 remains available where
                // the module execution is one step inside a larger task.
                supported_levels: vec![ExecutionLevel::L1, ExecutionLevel::L3],
                determinism: Determinism::NonIdempotent,
                side_effect: SideEffect::Process,
                confirmation: ConfirmationMode::OnSideEffect,
                concurrency_safe: false,
                default_timeout: Duration::from_secs(30),
                max_output_bytes: 32 * 1024,
                verification: "appcontainer-job-verified-wasi-v1".to_owned(),
                compensation: "worker-job-is-terminated-on-timeout-or-output-overflow".to_owned(),
            },
            folders,
            package_root,
            vault_root: PathBuf::from(vault_root),
            model_activity_gate,
        }
    }

    fn module_bytes(&self, supplied_path: &str) -> HarnessResult<Vec<u8>> {
        let path = Path::new(supplied_path);
        if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_none_or(|extension| !extension.eq_ignore_ascii_case("wasm"))
        {
            return Err(Failure::invalid(
                "smartvm.run_wasi.module_path",
                "module_path must name a .wasm file",
            ));
        }
        self.folders.read_bytes_bounded(path, MAX_MODULE_BYTES)
    }

    fn worker_from_package(&self) -> HarnessResult<(PathBuf, [u8; 32])> {
        let root = self.package_root.as_deref().ok_or_else(|| {
            tool_failure(
                "verified SmartVM package is unavailable",
                "No package root containing the verified worker was found. Local-install storage is not a runtime package.".to_owned(),
            )
        })?;
        Self::checked_worker(root)
    }

    fn checked_worker(package_root: &Path) -> HarnessResult<(PathBuf, [u8; 32])> {
        let root = std::fs::canonicalize(package_root).map_err(|error| {
            tool_failure(
                "package root could not be resolved",
                format!("{}: {error}", package_root.display()),
            )
        })?;
        let manifest_path = root.join(MANIFEST_FILE);
        use std::io::Read;
        crate::provisioning::safe_regular_file(&manifest_path)
            .map_err(|e| tool_failure("package manifest unavailable or unsafe", e))?;
        let file = std::fs::File::open(&manifest_path)
            .map_err(|error| tool_failure("package manifest is unavailable", error.to_string()))?;
        let metadata = file.metadata().map_err(|error| {
            tool_failure("package manifest metadata unavailable", error.to_string())
        })?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(tool_failure(
                "package manifest is invalid",
                "manifest must be a non-empty regular file".to_owned(),
            ));
        }
        if metadata.len() > MAX_PACKAGE_MANIFEST_BYTES {
            return Err(tool_failure(
                "package manifest exceeds SmartVM's bounded read limit",
                format!(
                    "manifest has {} bytes; the shared package limit is {} bytes",
                    metadata.len(),
                    MAX_PACKAGE_MANIFEST_BYTES
                ),
            ));
        }
        // Enforce the bound on the open handle even if the file grows.
        let mut bytes = Vec::new();
        file.take(metadata.len() + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| {
                tool_failure("package manifest could not be read", error.to_string())
            })?;
        if bytes.len() as u64 != metadata.len() {
            return Err(tool_failure(
                "package manifest size changed",
                "Retry after the package update.".into(),
            ));
        }
        let package: PocketManifest = serde_json::from_slice(&bytes).map_err(|error| {
            tool_failure("package manifest could not be parsed", error.to_string())
        })?;
        if package.product_id != PRODUCT_ID || package.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(tool_failure(
                "package identity does not match UNOONE",
                "SmartVM worker was not started".to_owned(),
            ));
        }
        let mut matches = package.platforms.windows.runtimes.iter().filter(|asset| {
            asset
                .path
                .replace('\\', "/")
                .eq_ignore_ascii_case(WORKER_RELATIVE_PATH)
        });
        let asset = matches.next().ok_or_else(|| {
            tool_failure(
                "SmartVM worker is not declared in the package manifest",
                WORKER_RELATIVE_PATH.into(),
            )
        })?;
        if matches.next().is_some() || asset.kind != AssetKind::RuntimeExecutable || !asset.required
        {
            return Err(tool_failure(
                "SmartVM worker declaration is ambiguous or invalid",
                "Expected one required executable.".into(),
            ));
        }
        if asset.size_bytes == 0 || asset.size_bytes > 32 * 1024 * 1024 {
            return Err(tool_failure(
                "SmartVM worker manifest size is invalid",
                "worker size must be between 1 byte and 32 MiB".to_owned(),
            ));
        }
        let digest = hex::decode(&asset.sha256).map_err(|error| {
            tool_failure("SmartVM worker manifest hash is invalid", error.to_string())
        })?;
        let expected_hash: [u8; 32] = digest.try_into().map_err(|_| {
            tool_failure(
                "SmartVM worker manifest hash is invalid",
                "SHA-256 must contain exactly 32 bytes".to_owned(),
            )
        })?;

        let relative = Path::new(&asset.path);
        if relative.is_absolute()
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
        {
            return Err(tool_failure(
                "SmartVM worker manifest path is unsafe",
                "worker path must be a normalized package-relative path".to_owned(),
            ));
        }
        crate::provisioning::safe_regular_file(&root.join(relative))
            .map_err(|e| tool_failure("SmartVM worker unavailable or unsafe", e))?;
        let worker = std::fs::canonicalize(root.join(relative)).map_err(|error| {
            tool_failure("SmartVM worker file is unavailable", error.to_string())
        })?;
        if !worker.starts_with(&root) {
            return Err(tool_failure(
                "SmartVM worker escaped the package root",
                "worker path containment check failed".to_owned(),
            ));
        }
        let worker_metadata = std::fs::metadata(&worker).map_err(|error| {
            tool_failure("SmartVM worker metadata is unavailable", error.to_string())
        })?;
        if !worker_metadata.is_file() || worker_metadata.len() != asset.size_bytes {
            return Err(tool_failure(
                "SmartVM worker size does not match its package manifest",
                format!(
                    "expected {} bytes, found {}",
                    asset.size_bytes,
                    worker_metadata.len()
                ),
            ));
        }
        // Measure actual bytes even during inspection. The controller independently
        // rechecks its launch handle; this report is not reusable authority.
        let file = std::fs::File::open(&worker)
            .map_err(|e| tool_failure("SmartVM worker unreadable", e.to_string()))?;
        let mut sha = Sha256::new();
        let size = std::io::copy(&mut file.take(asset.size_bytes + 1), &mut sha)
            .map_err(|e| tool_failure("SmartVM worker hash failed", e.to_string()))?;
        let actual: [u8; 32] = sha.finalize().into();
        if size != asset.size_bytes || actual != expected_hash {
            return Err(tool_failure(
                "SmartVM worker digest mismatch",
                "Package bytes changed.".into(),
            ));
        }
        Ok((worker, expected_hash))
    }
}

// A preview cannot acquire the execution leases or authorize a launch.
fn preview_stage(lab: bool, windows: bool, worker: bool, fits: bool) -> &'static str {
    match (lab, windows, worker, fits) {
        (false, _, _, _) => "disabled_in_build",
        (_, false, _, _) => "windows_required",
        (_, _, false, _) => "worker_unverified",
        (_, _, _, false) => "capacity_unavailable",
        _ => "execution_checks_pending",
    }
}

/// No user module, controller launch, lease acquisition or persisted decision.
pub(crate) fn inspect_package(root: &Path) -> serde_json::Value {
    let worker = SmartVmWasiTool::checked_worker(root);
    #[cfg(windows)]
    let capacity = match unoone_smartvm_controller::current_capacity() {
        Ok(snapshot) => match unoone_smartvm_controller::select_resource_plan(snapshot) {
            Ok(plan) => serde_json::json!({"fits":true, "wasm_memory_bytes":plan.wasm_memory_bytes,
                "commit_bytes":plan.process_commit_bytes, "cpu_basis_points":plan.cpu_rate_basis_points,
                "fuel":plan.fuel,"wall_ms":plan.wall_time.as_millis(),"output_bytes":plan.output_bytes}),
            Err(reason) => serde_json::json!({"fits":false,"reason":reason.to_string()}),
        },
        Err(_) => serde_json::json!({"fits":false,"reason":"Windows capacity unmeasured"}),
    };
    #[cfg(not(windows))]
    let capacity = serde_json::json!({"fits":false,"reason":"Windows-only controller"});
    let stage = preview_stage(
        crate::beta_scope::LAB,
        cfg!(windows),
        worker.is_ok(),
        capacity["fits"].as_bool() == Some(true),
    );
    serde_json::json!({"preview_stage":stage,"worker_matches_manifest":worker.is_ok(),
        "worker_reason":worker.err().map(|e| e.message.to_string()),"capacity":capacity,
        "module_limit_bytes":MAX_MODULE_BYTES,"input_limit_bytes":MAX_INPUT_BYTES,
        "isolation_tested":false,"execution_authorized":false})
}

fn require_smartvm_scope(lab: bool) -> HarnessResult<()> {
    if !lab {
        return Err(tool_failure(
            "SmartVM is disabled in this build",
            "Experimental WASI execution requires a qualification-lab build.".into(),
        ));
    }
    Ok(())
}

fn tool_failure(summary: &str, detail: String) -> Failure {
    Failure::new(
        ErrorCode::ToolFailed,
        FailureClass::Resource,
        "smartvm.run_wasi",
        summary,
    )
    .with_detail("reason", detail)
}

fn required_string<'a>(arguments: &'a ToolArguments, key: &str) -> HarnessResult<&'a str> {
    match arguments.get(key) {
        Some(Value::String(value)) => Ok(value),
        _ => Err(Failure::invalid(
            "smartvm.run_wasi.arguments",
            format!("{key} must be a string"),
        )),
    }
}

fn bounded_text(bytes: &[u8]) -> Result<&str, std::str::Utf8Error> {
    std::str::from_utf8(bytes)
}

fn truncate_utf8(value: &mut String, max_bytes: usize) {
    if value.len() <= max_bytes {
        return;
    }
    let mut boundary = max_bytes;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    value.truncate(boundary);
}

impl Tool for SmartVmWasiTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &ToolArguments) -> HarnessResult<()> {
        let unsupported = arguments
            .keys()
            .filter(|key| !matches!(key.as_str(), "module_path" | "input"))
            .take(12)
            .map(String::as_str)
            .collect::<Vec<_>>();
        if !unsupported.is_empty() {
            return Err(Failure::invalid(
                "smartvm.run_wasi.arguments",
                format!(
                    "unsupported argument key(s) {unsupported:?}; accepted keys are [module_path, input]"
                ),
            ));
        }
        let module_path = required_string(arguments, "module_path")?;
        if module_path.trim().is_empty()
            || module_path.len() > 4096
            || module_path.chars().any(char::is_control)
            || !module_path.to_ascii_lowercase().ends_with(".wasm")
        {
            return Err(Failure::invalid(
                "smartvm.run_wasi.module_path",
                "module_path must be a bounded .wasm path without control characters",
            ));
        }
        if let Some(value) = arguments.get("input") {
            let Some(input) = value.as_str() else {
                return Err(Failure::invalid(
                    "smartvm.run_wasi.input",
                    "input must be a UTF-8 string",
                ));
            };
            if input.len() > MAX_INPUT_BYTES {
                return Err(Failure::invalid(
                    "smartvm.run_wasi.input",
                    "input exceeds 8 MiB",
                ));
            }
        }
        Ok(())
    }

    fn execute(
        &self,
        arguments: &ToolArguments,
        context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        context.cancel.check("smartvm.run_wasi")?;
        // Enforce scope even for direct callers outside tool registration.
        require_smartvm_scope(crate::beta_scope::LAB)?;
        self.validate_arguments(arguments)?;
        let _model_activity_lease = self
            .model_activity_gate
            .clone()
            .try_write_owned()
            .map_err(|_| {
                Failure::new(
                    ErrorCode::Conflict,
                    FailureClass::Resource,
                    "smartvm.run_wasi",
                    "SmartVM is deferred while UNOONE inference or a model transition is active",
                )
                .with_detail(
                    "reason",
                    "the shared model-activity gate is occupied; retry after active generation or model transition completes",
                )
            })?;
        // The QLoRA trainer and its detached baseline/candidate evaluation
        // use separate child processes and scratch llama servers. They do not
        // acquire the serving manager's inference lease, so check the shared
        // training lifecycle after taking the same exclusive admission gate.
        // Training start takes that gate while registering/spawning its job,
        // which closes the check-then-start race in either direction.
        if let Some(reason) = crate::llama::training_defer_reason() {
            return Err(Failure::new(
                ErrorCode::Conflict,
                FailureClass::Resource,
                "smartvm.run_wasi",
                "SmartVM is deferred while local model training or its evaluation is active",
            )
            .with_detail("reason", reason));
        }

        #[cfg(not(windows))]
        return Err(tool_failure(
            "SmartVM execution is unavailable on this platform",
            "the verified AppContainer controller is Windows-only".to_owned(),
        ));

        #[cfg(windows)]
        self.execute_windows(arguments, context)
    }
}

#[cfg(windows)]
impl SmartVmWasiTool {
    // Called only while the outer execution scope holds the model gate.
    fn execute_windows(
        &self,
        arguments: &ToolArguments,
        context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        let module_path = required_string(arguments, "module_path")?;
        let input = arguments
            .get("input")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .as_bytes();
        // The gate alone cannot see a surviving trainer from a prior app
        // instance, nor a status-poll orphan recovery racing this call.
        // Hold the installation lease through controller teardown on every
        // return path. Never pass the lease into the isolated WASI guest.
        let _installation =
            crate::training_job::trainer_lease(&self.vault_root).map_err(|reason| {
                Failure::new(
                    ErrorCode::Conflict,
                    FailureClass::Resource,
                    "smartvm.run_wasi",
                    "SmartVM is deferred: exclusive installation lease unavailable",
                )
                .with_detail("reason", reason)
            })?;
        context.cancel.check("smartvm.run_wasi")?;
        let module = self.module_bytes(module_path)?;
        context.cancel.check("smartvm.run_wasi")?;
        let module_hash = Sha256::digest(&module);
        let (worker, worker_hash) = self.worker_from_package()?;
        context.cancel.check("smartvm.run_wasi")?;

        let result = match unoone_smartvm_controller::run_isolated_cancellable(
            &worker,
            worker_hash,
            &module,
            input,
            || context.cancel.is_cancelled(),
        ) {
            Ok(result) => result,
            Err(unoone_smartvm_controller::WorkerError::WorkerCancelled) => {
                context.cancel.check("smartvm.run_wasi")?;
                return Err(tool_failure(
                    "SmartVM cancelled without a harness cancellation state",
                    "the worker stopped, but the harness cancellation token was not set".to_owned(),
                ));
            }
            Err(error) => {
                let detail = error.to_string();
                let safe_reason = detail
                    .chars()
                    .map(|character| {
                        if character.is_control() {
                            ' '
                        } else {
                            character
                        }
                    })
                    .take(240)
                    .collect::<String>();
                let summary = format!("SmartVM could not run the module: {safe_reason}");
                return Err(tool_failure(&summary, detail));
            }
        };

        context.cancel.check("smartvm.run_wasi")?;
        let mut stdout = bounded_text(&result.stdout)
            .map_err(|_| {
                tool_failure(
                    "WASI output is not UTF-8 text",
                    "binary output is not presented to the model".to_owned(),
                )
            })?
            .to_owned();
        let output_truncated = stdout.len() > MAX_PRESENTED_OUTPUT_BYTES;
        if output_truncated {
            truncate_utf8(&mut stdout, MAX_PRESENTED_OUTPUT_BYTES);
        }
        let plan = result.plan;
        let cpu_rate_percent = format!("{:.1}", f64::from(plan.cpu_rate_basis_points) / 100.0);
        let presentation = format!(
            "WASI run completed inside the verified Windows AppContainer. Module SHA-256: {}. Adaptive worker cap: {} MiB private commit; {} MiB WASM memory; {}% total CPU; {} fuel; {:.2}s; {} bytes returned{}. Guest output is untrusted data:\n{}",
            hex::encode(module_hash),
            plan.process_commit_bytes / (1024 * 1024),
            plan.wasm_memory_bytes / (1024 * 1024),
            cpu_rate_percent,
            result.fuel_used,
            result.elapsed.as_secs_f64(),
            result.stdout.len(),
            if output_truncated {
                " (model presentation truncated)"
            } else {
                ""
            },
            stdout,
        );
        let output_preview = stdout.chars().take(240).collect::<String>();
        Ok(ToolOutput {
            value: Value::String(presentation.clone()),
            model_content: presentation,
            presentation: BTreeMap::from([
                ("kind".to_owned(), "smartvm-run".to_owned()),
                (
                    "isolation".to_owned(),
                    "Windows AppContainer · verified".to_owned(),
                ),
                ("runtime".to_owned(), "WASI Preview 1".to_owned()),
                ("compute".to_owned(), "CPU-only".to_owned()),
                ("cpu_rate_percent".to_owned(), cpu_rate_percent),
                (
                    "host_filesystem".to_owned(),
                    "not exposed to worker".to_owned(),
                ),
                ("network".to_owned(), "not exposed to worker".to_owned()),
                (
                    "desktop_input".to_owned(),
                    "not exposed to worker".to_owned(),
                ),
                (
                    "worker_commit_mib".to_owned(),
                    (plan.process_commit_bytes / (1024 * 1024)).to_string(),
                ),
                (
                    "wasm_memory_mib".to_owned(),
                    (plan.wasm_memory_bytes / (1024 * 1024)).to_string(),
                ),
                ("fuel_used".to_owned(), result.fuel_used.to_string()),
                (
                    "elapsed_seconds".to_owned(),
                    format!("{:.2}", result.elapsed.as_secs_f64()),
                ),
                ("output_bytes".to_owned(), result.stdout.len().to_string()),
                ("output_preview".to_owned(), output_preview),
                (
                    "module_sha256_prefix".to_owned(),
                    hex::encode(&module_hash[..6]),
                ),
            ]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbharat_harness_core::RootedFs;
    use serde_json::json;
    use tempfile::TempDir;

    fn fixture() -> (TempDir, SmartVmWasiTool, Vec<u8>) {
        fixture_with_gate(std::sync::Arc::new(tokio::sync::RwLock::new(())))
    }

    fn fixture_with_gate(
        model_activity_gate: std::sync::Arc<tokio::sync::RwLock<()>>,
    ) -> (TempDir, SmartVmWasiTool, Vec<u8>) {
        let temporary = tempfile::tempdir().expect("temp directory");
        let package_root = temporary.path().join("package");
        let workspace = temporary.path().join("workspace");
        let worker_path = package_root.join(WORKER_RELATIVE_PATH);
        std::fs::create_dir_all(worker_path.parent().unwrap()).expect("worker directory");
        std::fs::create_dir_all(&workspace).expect("workspace directory");
        let worker_bytes = b"synthetic smartvm worker bytes".to_vec();
        std::fs::write(&worker_path, &worker_bytes).expect("worker fixture");
        let worker_hash = hex::encode(Sha256::digest(&worker_bytes));
        let manifest = json!({
            "product_id": PRODUCT_ID,
            "schema_version": MANIFEST_SCHEMA_VERSION,
            "pai_version": "test-version",
            "vault": {
                "id_path": "VAULT/identity/vault.id",
                "expected_id": "test-vault",
                "id_sha256": null
            },
            "platforms": {
                "windows": {
                    "architectures": ["x86_64"],
                    "desktop": {
                        "id": "unoone-power",
                        "kind": "DESKTOP_EXECUTABLE",
                        "path": "APPS/WINDOWS/UnoOnePower.exe",
                        "size_bytes": 1,
                        "sha256": "00".repeat(32)
                    },
                    "runtimes": [{
                        "id": "runtime-smartvm-worker",
                        "kind": "RUNTIME_EXECUTABLE",
                        "path": WORKER_RELATIVE_PATH,
                        "size_bytes": worker_bytes.len(),
                        "sha256": worker_hash
                    }]
                }
            }
        });
        std::fs::write(
            package_root.join(MANIFEST_FILE),
            serde_json::to_vec(&manifest).expect("serialize test manifest"),
        )
        .expect("write test manifest");
        let root = RootedFs::new(&workspace).expect("workspace fence");
        let folders = GrantedFolders::new(vec![root]).expect("granted folders");
        let tool = SmartVmWasiTool::new(
            folders,
            Some(package_root.clone()),
            workspace.to_string_lossy().as_ref(),
            model_activity_gate,
        );
        (temporary, tool, worker_bytes)
    }

    #[test]
    fn preview_never_confuses_capacity_with_permission() {
        for windows in [true, false] {
            for worker in [true, false] {
                for fits in [true, false] {
                    assert_eq!(
                        preview_stage(false, windows, worker, fits),
                        "disabled_in_build"
                    );
                }
            }
        }
        assert_eq!(preview_stage(true, false, true, true), "windows_required");
        assert_eq!(preview_stage(true, true, false, true), "worker_unverified");
        assert_eq!(
            preview_stage(true, true, true, false),
            "capacity_unavailable"
        );
        assert_eq!(
            preview_stage(true, true, true, true),
            "execution_checks_pending"
        );
    }

    #[test]
    fn direct_execution_requires_lab_scope() {
        let failure = require_smartvm_scope(false).unwrap_err();
        assert_eq!(failure.operation, "smartvm.run_wasi");
        assert!(failure.message.contains("disabled"));
        assert!(require_smartvm_scope(true).is_ok());
    }

    #[test]
    fn resolves_only_the_manifest_pinned_worker_inside_the_package() {
        let (_temporary, tool, bytes) = fixture();
        let (path, hash) = tool.worker_from_package().expect("pinned worker");
        assert!(path.is_file());
        let expected: [u8; 32] = Sha256::digest(bytes).into();
        assert_eq!(hash, expected);
    }

    #[test]
    fn explicit_single_module_execution_is_an_l1_action_and_keeps_l3_support() {
        let (_temporary, tool, _) = fixture();
        assert!(tool
            .manifest()
            .supported_levels
            .contains(&ExecutionLevel::L1));
        assert!(tool
            .manifest()
            .supported_levels
            .contains(&ExecutionLevel::L3));
        assert_eq!(tool.manifest().default_timeout, Duration::from_secs(30));
        assert_eq!(tool.manifest().max_output_bytes, 32 * 1024);
    }

    #[test]
    fn accepts_actual_package_sized_manifest_above_legacy_four_mib_limit() {
        let (_temporary, tool, _) = fixture();
        let manifest_path = tool
            .package_root
            .as_ref()
            .expect("test fixture package root")
            .join(MANIFEST_FILE);
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).expect("read fixture manifest"))
                .expect("parse fixture manifest");
        // The user-visible failure involved a real 17,773,796-byte package
        // manifest. Keep this regression at least that large so it exercises
        // the production scale, not merely a token amount over the former
        // 4 MiB cap.
        manifest["size_bound_regression_padding"] =
            serde_json::Value::String("x".repeat(17_773_796));
        std::fs::write(
            &manifest_path,
            serde_json::to_vec(&manifest).expect("serialize large fixture manifest"),
        )
        .expect("write large fixture manifest");
        let size = std::fs::metadata(&manifest_path)
            .expect("stat large fixture manifest")
            .len();
        assert!(size >= 17_773_796, "manifest was only {size} bytes");
        assert!(tool.worker_from_package().is_ok());
    }

    #[test]
    fn inspection_rejects_equal_size_worker_replacement() {
        let (_temporary, tool, mut bytes) = fixture();
        let (worker, _) = tool.worker_from_package().unwrap();
        bytes[0] ^= 1;
        std::fs::write(worker, bytes).unwrap();
        assert!(tool.worker_from_package().is_err());
    }

    #[test]
    fn refuses_worker_size_changes_after_manifest_creation() {
        let (_temporary, tool, _) = fixture();
        let worker = tool
            .package_root
            .as_ref()
            .expect("test fixture package root")
            .join(WORKER_RELATIVE_PATH);
        std::fs::write(worker, b"replaced worker with a different size").expect("tamper fixture");
        assert!(tool.worker_from_package().is_err());
    }

    #[test]
    fn validates_wasm_only_arguments_and_bounds_input() {
        let (_temporary, tool, _) = fixture();
        let mut arguments = ToolArguments::new();
        arguments.insert(
            "module_path".to_owned(),
            Value::String("transform.wasm".to_owned()),
        );
        tool.validate_arguments(&arguments)
            .expect("module_path-only is valid and input defaults empty");
        arguments.insert("shell".to_owned(), Value::String("cmd".to_owned()));
        let unexpected = tool
            .validate_arguments(&arguments)
            .expect_err("unknown argument must be refused");
        assert!(unexpected.message.contains("shell"));
        assert!(unexpected.message.contains("module_path, input"));
        arguments.remove("shell");
        arguments.insert(
            "module_path".to_owned(),
            Value::String("command.exe".to_owned()),
        );
        assert!(tool.validate_arguments(&arguments).is_err());
        arguments.insert(
            "module_path".to_owned(),
            Value::String("transform.wasm".to_owned()),
        );
        arguments.insert(
            "input".to_owned(),
            Value::String("x".repeat(MAX_INPUT_BYTES + 1)),
        );
        assert!(tool.validate_arguments(&arguments).is_err());
    }

    #[tokio::test]
    async fn defers_worker_while_model_inference_holds_the_shared_gate() {
        use inbharat_harness_core::{
            CancellationToken, ExecutionBroker, ExecutionLevel, LocalExecutionBroker, ToolContext,
        };

        let gate = std::sync::Arc::new(tokio::sync::RwLock::new(()));
        let (temporary, tool, _) = fixture_with_gate(std::sync::Arc::clone(&gate));
        let workspace = temporary.path().join("workspace");
        std::fs::write(workspace.join("deferred.wasm"), b"not run while gated")
            .expect("write granted module fixture");
        let _active_inference = gate.clone().read_owned().await;
        let filesystem = RootedFs::new(&workspace)
            .expect("fence fixture workspace")
            .with_limits(1024 * 1024, 1024 * 1024);
        let broker = LocalExecutionBroker::new(filesystem, std::iter::empty::<String>());
        let cancel = CancellationToken::new();
        let context = ToolContext {
            actor: "smartvm-gate-test",
            level: ExecutionLevel::L3,
            execution: &broker as &dyn ExecutionBroker,
            cancel: &cancel,
        };
        let mut arguments = ToolArguments::new();
        arguments.insert(
            "module_path".to_owned(),
            Value::String("deferred.wasm".to_owned()),
        );

        let failure = tool
            .execute(&arguments, &context)
            .expect_err("SmartVM must defer during active model inference");
        assert_eq!(failure.code, ErrorCode::Conflict);
        assert_eq!(
            failure.operation, "smartvm.run_wasi",
            "the refusal should remain a typed harness tool result"
        );
        assert!(failure.message.contains("deferred"));
        assert_eq!(
            failure.details.get("reason").map(String::as_str),
            Some("the shared model-activity gate is occupied; retry after active generation or model transition completes")
        );
    }

    #[cfg(windows)]
    #[test]
    fn surviving_trainer_blocks_execution_and_error_releases_both_gates() {
        use inbharat_harness_core::{CancellationToken, LocalExecutionBroker};
        let (tmp, tool, _) = fixture();
        let fs = RootedFs::new(tmp.path().join("workspace")).unwrap();
        let broker = LocalExecutionBroker::new(fs, std::iter::empty::<String>());
        let cancel = CancellationToken::new();
        let context = ToolContext {
            actor: "lease-test",
            level: ExecutionLevel::L3,
            execution: &broker,
            cancel: &cancel,
        };
        let mut args = ToolArguments::new();
        args.insert("module_path".into(), Value::String("missing.wasm".into()));
        let lease = crate::training_job::trainer_lease(&tool.vault_root).unwrap();
        let survivor = lease.try_clone().unwrap();
        drop(lease);
        let failure = tool.execute(&args, &context).unwrap_err();
        assert_eq!(failure.code, ErrorCode::Conflict);
        drop(survivor);
        assert!(tool.execute(&args, &context).is_err());
        assert!(tool.model_activity_gate.try_write().is_ok());
        assert!(crate::training_job::trainer_lease(&tool.vault_root).is_ok());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "build unoone-smartvm-worker first; this exercises a real Windows AppContainer launch"]
    fn tool_runs_a_granted_wasm_module_through_the_windows_controller() {
        use inbharat_harness_core::{
            CancelCause, CancellationToken, ExecutionBroker, ExecutionLevel, LocalExecutionBroker,
            ToolContext,
        };

        let (temporary, tool, _) = fixture();
        let test_exe = std::env::current_exe().expect("test executable");
        let worker = test_exe
            .parent()
            .and_then(Path::parent)
            .expect("target debug directory")
            .join("unoone-smartvm-worker.exe");
        assert!(
            worker.is_file(),
            "build the SmartVM worker before this test"
        );

        let package_worker = tool
            .package_root
            .as_ref()
            .expect("test fixture package root")
            .join(WORKER_RELATIVE_PATH);
        std::fs::copy(&worker, &package_worker).expect("copy actual worker into fixture");
        let worker_bytes = std::fs::read(&package_worker).expect("read worker for test manifest");
        let manifest_path = tool
            .package_root
            .as_ref()
            .expect("test fixture package root")
            .join(MANIFEST_FILE);
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).expect("read fixture manifest"))
                .expect("parse fixture manifest");
        let runtime = &mut manifest["platforms"]["windows"]["runtimes"][0];
        runtime["size_bytes"] = json!(worker_bytes.len());
        runtime["sha256"] = json!(hex::encode(Sha256::digest(&worker_bytes)));
        std::fs::write(
            manifest_path,
            serde_json::to_vec(&manifest).expect("serialize updated fixture manifest"),
        )
        .expect("update fixture manifest");

        // Compute an actual result in WASI, then return it through the full
        // manifest-pinned tool path and verified Windows AppContainer worker.
        let wasm = wat::parse_str(
            r#"(module
              (import "wasi_snapshot_preview1" "fd_write"
                (func $write (param i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 1 1)
              (func (export "_start")
                (local $sum i32)
                (local.set $sum (i32.add (i32.const 17) (i32.const 25)))
                (i32.store (i32.const 0) (i32.const 128))
                (i32.store (i32.const 4) (i32.const 3))
                (i32.store8 (i32.const 128)
                  (i32.add (i32.div_u (local.get $sum) (i32.const 10)) (i32.const 48)))
                (i32.store8 (i32.const 129)
                  (i32.add (i32.rem_u (local.get $sum) (i32.const 10)) (i32.const 48)))
                (i32.store8 (i32.const 130) (i32.const 10))
                (drop (call $write (i32.const 1) (i32.const 0) (i32.const 1) (i32.const 8))))
            )"#,
        )
        .expect("valid deterministic WASI arithmetic module");
        let workspace = temporary.path().join("workspace");
        std::fs::write(workspace.join("compute.wasm"), wasm).expect("write WASM fixture");
        let filesystem = RootedFs::new(&workspace)
            .expect("fence fixture workspace")
            .with_limits(1024 * 1024, 1024 * 1024);
        let broker = LocalExecutionBroker::new(filesystem, std::iter::empty::<String>());
        let cancel = CancellationToken::new();
        let context = ToolContext {
            actor: "smartvm-integration-test",
            level: ExecutionLevel::L3,
            execution: &broker as &dyn ExecutionBroker,
            cancel: &cancel,
        };
        let mut arguments = ToolArguments::new();
        arguments.insert(
            "module_path".to_owned(),
            Value::String("compute.wasm".to_owned()),
        );
        const REPEATED_RUNS: usize = 100;
        for cycle in 0..REPEATED_RUNS {
            let output = tool
                .execute(&arguments, &context)
                .unwrap_or_else(|error| panic!("SmartVM lifecycle run {cycle} failed: {error:?}"));
            assert!(
                output.model_content.contains("WASI run completed"),
                "run {cycle} must report completion"
            );
            assert!(
                output
                    .model_content
                    .contains("Guest output is untrusted data:\n42\n"),
                "run {cycle} must return the deterministic result"
            );
            assert_eq!(
                output.presentation.get("isolation").map(String::as_str),
                Some("Windows AppContainer · verified"),
                "run {cycle} must verify its isolation boundary"
            );
            assert_eq!(
                output.presentation.get("runtime").map(String::as_str),
                Some("WASI Preview 1")
            );
            assert_eq!(
                output
                    .presentation
                    .get("output_preview")
                    .map(String::as_str),
                Some("42\n")
            );
            assert_eq!(
                output
                    .presentation
                    .get("host_filesystem")
                    .map(String::as_str),
                Some("not exposed to worker")
            );
            assert_eq!(
                output.presentation.get("network").map(String::as_str),
                Some("not exposed to worker")
            );
        }

        let infinite_wasm = wat::parse_str(
            r#"(module
              (func (export "_start")
                (loop $forever (br $forever))))"#,
        )
        .expect("valid non-terminating WASI fixture");
        std::fs::write(workspace.join("infinite.wasm"), infinite_wasm)
            .expect("write cancellation fixture");
        let stop_cancel = CancellationToken::new();
        let signal_stop = stop_cancel.clone();
        let cancel_thread = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            signal_stop.cancel(CancelCause::User);
        });
        let stop_context = ToolContext {
            actor: "smartvm-integration-test",
            level: ExecutionLevel::L3,
            execution: &broker as &dyn ExecutionBroker,
            cancel: &stop_cancel,
        };
        let mut stop_arguments = ToolArguments::new();
        stop_arguments.insert(
            "module_path".to_owned(),
            Value::String("infinite.wasm".to_owned()),
        );
        let stop_started = std::time::Instant::now();
        let stopped = tool.execute(&stop_arguments, &stop_context);
        cancel_thread.join().expect("cancellation signal thread");
        let failure = stopped.expect_err("cancelled WASI execution must not return output");
        assert_eq!(failure.code, ErrorCode::Cancelled);
        assert!(
            stop_started.elapsed() < std::time::Duration::from_secs(10),
            "the harness stop must not wait for the worker's 25-second timeout"
        );
        assert!(tool.model_activity_gate.try_write().is_ok());
        assert!(crate::training_job::trainer_lease(&tool.vault_root).is_ok());
        let next = tool
            .execute(&arguments, &context)
            .expect("a fresh task must run after cancellation");
        assert_eq!(
            next.presentation.get("output_preview").map(String::as_str),
            Some("42\n")
        );
    }
}
