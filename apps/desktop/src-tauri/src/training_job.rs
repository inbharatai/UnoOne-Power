#![allow(dead_code)]
//! Phase-4 Private Learning Engine (2026-11-08): the training-job
//! orchestrator. Owner-delegated mandate; gated END-TO-END by the same
//! trio the decision record binds: the dataset row trigger (G1), the exact
//! workload-consent sentence (G3, driving `TrainingWorkloadConsentStore`
//! which was dormant-by-design for this call), and a PASS from the
//! 7-gate `training_admission` (G4 target class). The company workspace
//! never trains (G5; admission to the lane refuses it before anything is
//! spawned).
//!
//! Pipeline (single job at a time; a training job owns the machine):
//!   queue → prepare (runtime FULL verify + dataset staging + leakage
//!   check) → train (isolated Python worker, the TRAIN leaf) → convert
//!   (PEFT adapter → GGUF LoRA, via the leaf's pinned tool) → evaluate
//!   (the pre-registered harness, Phase-4 module) → register (model_compat
//!   writer trio, ONLY on a PASS verdict) — every phase writes its job
//!   record so the ledger is append-only truth.
//!
//! Honesty invariants (decision record §5): a failed/cancelled/rejected
//! job NEVER registers an adapter; eval verdicts come from the harness
//! only; nothing here networks.

use crate::documents;
use crate::learning_corrections;
use crate::model_compat;
use crate::training_admission::TrainingWorkloadConsentStore;
use crate::training_runtime;
use unoone_vault_core::{Record, RecordType, Vault};

pub const TRAINING_JOB_KIND: &str = "learning_training_job";
pub const TRAINING_JOB_SCHEMA: u32 = 1;
pub const JOB_STATUS_QUEUED: &str = "queued";
pub const JOB_STATUS_PREPARING: &str = "preparing";
pub const JOB_STATUS_TRAINING: &str = "training";
pub const JOB_STATUS_CONVERTING: &str = "converting";
pub const JOB_STATUS_EVALUATING: &str = "evaluating";
pub const JOB_STATUS_REJECTED: &str = "eval_rejected";
pub const JOB_STATUS_COMPLETED: &str = "completed";
pub const JOB_STATUS_FAILED: &str = "failed";
pub const JOB_STATUS_CANCELLED: &str = "cancelled";

const SCAN_LIMIT: usize = 8192;
/// Legacy serde default for `backend_id`: records written before the
/// Track B-1 registry existed read back with this honest marker.
fn pre_registry_backend() -> String {
    crate::training_backends::pre_registry_marker().to_owned()
}
const MAX_STAGE_NOTES: usize = 64;
/// The vault job record (kind-tagged MEMORY record, tombstone-then-write).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TrainingJobRecord {
    pub kind: String,
    pub schema: u32,
    /// `ljb-` + 16 hex — sha256-chain over (dataset_id, base digests,
    /// consented_at, created_at) per the lane's derivation law.
    pub job_id: String,
    pub dataset_id: String,
    pub base_sha256: String,
    /// The deployed GGUF artifact the adapter serves over (the eval and
    /// registry pair both key on its digest, never a name).
    pub base_artifact_path: String,
    pub workspace: String,
    pub status: String,
    pub consented_at: String,
    /// The measured admission verdict, recorded verbatim at start.
    pub admission: serde_json::Value,
    /// A1 dataset admission verdict (2026-11-12, QLoRA research memo),
    /// recorded verbatim at start — the re-derived partition's floors,
    /// duplicate share, length sanity and holdout existence. Backward-
    /// compatible with schema v1: older records deserialize as None.
    #[serde(default)]
    pub dataset_admission: Option<serde_json::Value>,
    /// A4 overfit tripwire verdict (2026-11-12, QLoRA research memo),
    /// measured over the trainer's loss series at verdict time — the
    /// memorization signature (train loss collapsed below 0.2 + flat recent
    /// window) recorded verbatim; the holdout never entered the trainer, so
    /// the note carries that honesty clause. Backward-compatible: None.
    #[serde(default)]
    pub overfit_tripwire: Option<serde_json::Value>,
    /// The serving config the job was launched under (conditions contract:
    /// the eval legs run over THIS owner-serving lane config — model-agnostic,
    /// digest-keyed, never a name-derived decision).
    #[serde(default)]
    pub serving_template: Option<crate::llama::ModelConfig>,
    /// The TrainJob backend registry id this job was admitted under (Track
    /// B-1, 2026-11-23). Backward-compatible: records that predate the
    /// registry read back as "pre-registry".
    #[serde(default = "pre_registry_backend")]
    pub backend_id: String,
    /// Append-only stage notes; bounded by MAX_STAGE_NOTES per record.
    pub stage_notes: Vec<String>,
    /// Evaluation input, not a registration. Never re-evaluate swapped bytes on restart.
    #[serde(default)]
    pub evaluation_input_sha256: Option<String>,
    /// Adapter facts, filled ONLY after the pre-registered eval PASSES
    /// (a rejected/failed job leaves these absent — the honesty invariant).
    #[serde(default)]
    pub adapter_sha256: Option<String>,
    #[serde(default)]
    pub adapter_path: Option<String>,
    #[serde(default)]
    pub adapter_gguf_sha256: Option<String>,
    #[serde(default)]
    pub eval_verdict: Option<serde_json::Value>,
    pub loss_tail: Option<serde_json::Value>,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339()
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn valid_workspace(workspace: &str) -> bool {
    workspace == learning_corrections::WORKSPACE_PERSONAL
        || workspace == learning_corrections::WORKSPACE_COMPANY
}

fn safe_job_id(id: &str) -> bool {
    id.starts_with("ljb-") && id.len() == 20 && id[4..].bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn validate_job(item: &TrainingJobRecord) -> Result<(), String> {
    if item.kind != TRAINING_JOB_KIND || item.schema != TRAINING_JOB_SCHEMA {
        return Err("kind/schema mismatch".into());
    }
    if !safe_job_id(&item.job_id) {
        return Err("job_id must be `ljb-` + 16 hex characters".into());
    }
    if !is_sha256_hex(&item.base_sha256) {
        return Err("base_sha256 must be a 64-hex digest".into());
    }
    if item.base_artifact_path.trim().is_empty() {
        return Err("base_artifact_path must be the deployed GGUF path".into());
    }
    if !valid_workspace(&item.workspace) {
        return Err(format!(
            "workspace must be '{}' or '{}'",
            learning_corrections::WORKSPACE_PERSONAL,
            learning_corrections::WORKSPACE_COMPANY
        ));
    }
    match item.status.as_str() {
        // Every status must be one of the ledger's nine (single source of truth).
        s if statuses().contains(&s) => {}
        other => return Err(format!("unknown job status '{}'", other)),
    }
    if item.consented_at.trim().is_empty() {
        return Err("a job record without the consent moment is refuse-shaped".into());
    }
    if matches!(item.status.as_str(), JOB_STATUS_COMPLETED) {
        if !item.adapter_sha256.as_deref().is_some_and(is_sha256_hex) {
            return Err(
                "a completed job must carry its adapter digest (never a fabricated completion)"
                    .into(),
            );
        }
        if item
            .eval_verdict
            .as_ref()
            .and_then(|v| v["verdict_pass"].as_bool())
            != Some(true)
        {
            return Err("a completed job must carry an explicit passing eval verdict".into());
        }
    }
    if matches!(item.status.as_str(), JOB_STATUS_REJECTED)
        && item
            .eval_verdict
            .as_ref()
            .and_then(|v| v["verdict_pass"].as_bool())
            != Some(false)
    {
        return Err("a rejected job must carry the eval verdict that rejected it".into());
    }
    if item.status != JOB_STATUS_COMPLETED
        && (item.adapter_sha256.is_some()
            || item.adapter_gguf_sha256.is_some()
            || item.adapter_path.is_some())
    {
        return Err("only a completed job may claim a registered adapter".into());
    }
    Ok(())
}

/// The status values a job may TRANSITION to while its record is alive.
fn status_transition_allowed(current: &str, next: &str) -> bool {
    const LIVE_CHAIN: [&str; 5] = [
        JOB_STATUS_QUEUED,
        JOB_STATUS_PREPARING,
        JOB_STATUS_TRAINING,
        JOB_STATUS_CONVERTING,
        JOB_STATUS_EVALUATING,
    ];
    let pos = |x: &str| LIVE_CHAIN.iter().position(|v| *v == x);
    match (pos(current), pos(next)) {
        // Forward-only movement through the live chain.
        (Some(a), Some(b)) if b > a => true,
        // A QUEUED job that never staged can only cancel or fail.
        (Some(0), None) => matches!(next, JOB_STATUS_CANCELLED | JOB_STATUS_FAILED),
        (Some(_), None) if matches!(next, JOB_STATUS_REJECTED | JOB_STATUS_COMPLETED) => {
            current == JOB_STATUS_EVALUATING
        }
        (Some(_), None) => matches!(next, JOB_STATUS_FAILED | JOB_STATUS_CANCELLED),
        // A terminal status never mutates.
        _ => false,
    }
}

pub fn statuses() -> [&'static str; 9] {
    [
        JOB_STATUS_QUEUED,
        JOB_STATUS_PREPARING,
        JOB_STATUS_TRAINING,
        JOB_STATUS_CONVERTING,
        JOB_STATUS_EVALUATING,
        JOB_STATUS_REJECTED,
        JOB_STATUS_COMPLETED,
        JOB_STATUS_FAILED,
        JOB_STATUS_CANCELLED,
    ]
}

impl TrainingJobRecord {
    /// Terminal statuses: a job in one of these cannot mutate further.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            JOB_STATUS_REJECTED | JOB_STATUS_COMPLETED | JOB_STATUS_FAILED | JOB_STATUS_CANCELLED
        )
    }

    pub fn push_note(&mut self, note: String) {
        let note = if note.chars().count() > 300 {
            format!("{}…", note.chars().take(300).collect::<String>())
        } else {
            note
        };
        if self.stage_notes.len() == MAX_STAGE_NOTES {
            self.stage_notes.remove(0);
        }
        self.stage_notes.push(note);
        self.updated_at = now_iso();
    }
}

/// The job identity: sha256-chain (derivation law of the lane).
fn job_id(dataset_id: &str, base_sha256: &str, consented_at: &str, created_at: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(
        format!(
            "{}\u{1f}{}\u{1f}{}\u{1f}{}",
            dataset_id, base_sha256, consented_at, created_at
        )
        .as_bytes(),
    );
    format!("ljb-{}", &hex64(&digest)[..16])
}

fn hex64(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn scan_job_records(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<(String, TrainingJobRecord)> {
    let mut out = Vec::new();
    for entry in documents::scan_record_metadata(vault_root)
        .into_iter()
        .take(SCAN_LIMIT)
    {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone {
            continue;
        }
        let Ok(item) = serde_json::from_slice::<TrainingJobRecord>(&plaintext) else {
            continue;
        };
        if item.kind != TRAINING_JOB_KIND || !safe_job_id(&item.job_id) {
            continue;
        }
        out.push((entry.record_id, item));
    }
    out
}

pub fn load_job_records_from_vault(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> Vec<TrainingJobRecord> {
    let mut best: std::collections::HashMap<String, TrainingJobRecord> = Default::default();
    for (_, item) in scan_job_records(vault_root, vault) {
        match best.get(&item.job_id) {
            Some(current) if current.updated_at >= item.updated_at => {}
            _ => {
                best.insert(item.job_id.clone(), item);
            }
        }
    }
    let mut out: Vec<TrainingJobRecord> = best.into_values().collect();
    out.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.job_id.cmp(&b.job_id))
    });
    out
}

fn write_job_record(vault: &mut Vault, item: &TrainingJobRecord) -> Result<(), String> {
    validate_job(item)?;
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let content =
        serde_json::to_vec(item).map_err(|e| format!("Job record encode failed: {}", e))?;
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Job record write failed: {}", e))?;
    Ok(())
}

/// Tombstone-then-write refresh of one job by id.
pub fn save_job_record_to_vault(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    item: &TrainingJobRecord,
) -> Result<(), String> {
    validate_job(item)?;
    for (record_id, current) in scan_job_records(vault_root, vault) {
        if current.job_id == item.job_id {
            // The forward-only law lives at the WRITE boundary: a status
            // move the ledger refuses never reaches it.
            if current.is_terminal() && current.status == item.status {
                return Err("terminal job cannot be rewritten".into());
            }
            if current.status != item.status {
                if current.is_terminal() {
                    return Err(format!(
                        "job {} is terminal ({}) and never mutates in the ledger",
                        item.job_id, current.status
                    ));
                }
                if !status_transition_allowed(&current.status, &item.status) {
                    return Err(format!(
                        "job status {} → {} is not an allowed transition (the chain is forward-only)",
                        current.status, item.status
                    ));
                }
                // Status moved: the previous record tombstones (append-only ledger).
                vault
                    .delete_record(&record_id, "DESKTOP", "training-job-advanced")
                    .map_err(|e| format!("Job tombstone failed: {}", e))?;
            } else {
                // Same status (annotation update): tombstone-then-write too.
                vault
                    .delete_record(&record_id, "DESKTOP", "training-job-refresh")
                    .map_err(|e| format!("Job tombstone failed: {}", e))?;
            }
        }
    }
    write_job_record(vault, item)
}

// ---------------------------------------------------------------------------
// The live single-job manager
// ---------------------------------------------------------------------------

pub struct LiveJob {
    pub job_id: String,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub started_at: String,
    /// The detached trainer child; `None` after the child was reaped.
    pub child: Option<std::process::Child>,
    // Retain the parent copy through reap, completion and cleanup.
    _lease: std::fs::File,
}

static LIVE_JOB: std::sync::OnceLock<std::sync::Mutex<Option<LiveJob>>> =
    std::sync::OnceLock::new();

fn live_slot() -> &'static std::sync::Mutex<Option<LiveJob>> {
    LIVE_JOB.get_or_init(|| std::sync::Mutex::new(None))
}

// ---------------------------------------------------------------------------
// Orphan recovery (2026-11-09): the convert/eval completion pipeline runs
// INSIDE the app process as a detached task, so an app-process exit can take
// it away and leave a non-terminal record that nothing ever advanced (live
// defect the first gated live run caught: a mid-run exit after the trainer
// child had been reaped left a record parked on `evaluating` forever). On the
// next Training-tab status read with no live job, the poll now either resumes
// the completion pipeline (convert/eval are re-runnable: convert is
// deterministic, the eval re-decides its verdict from scratch) or defers
// unresolved trainers. Resume uses the original pipeline — it can never
// register anything short of a PASS verdict (honesty invariant 4).
// ---------------------------------------------------------------------------

fn completion_in_flight_slot() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(Default::default()))
}

/// Whether ANY completion pipeline (convert → eval) is running in this
/// process. The boot model ladder defers to this: this machine's 8 GB VRAM
/// cannot hold the resident serving model AND an eval scratch 12B at once
/// (live-caught 2026-11-10: the auto-load landed mid-eval, the candidate
/// leg's scratch server stalled mid-load, its health wait expired, the run
/// was burned).
pub fn any_completion_in_flight() -> bool {
    !completion_in_flight_slot()
        .lock()
        .expect("completion in-flight state lock")
        .is_empty()
}

/// Whether a trainer child is live in this process (pub shim for the boot
/// ladder's deference: the eval at the end of a run needs the lane free).
pub fn any_training_live() -> bool {
    live_job_info().is_some()
}

/// Mark this job's completion pipeline as running in THIS process. Returns
/// false when ANY job owns the slot — a poll must never stack a second pipeline.
fn mark_completion_in_flight(job_id: &str) -> bool {
    let mut slot = completion_in_flight_slot()
        .lock()
        .expect("completion in-flight state lock");
    slot.is_empty() && slot.insert(job_id.to_string())
}

fn completion_finished(job_id: &str) {
    completion_in_flight_slot()
        .lock()
        .expect("completion in-flight state lock")
        .remove(job_id);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OrphanAction {
    /// Trainer stage: the trainer child was owned by the process that
    /// exited. Fail the record honestly (with log tails preserved); the job
    /// registered nothing.
    FailTrainerLost,
    /// Convert/eval stage: the completion pipeline is re-runnable, so the
    /// record resumes instead of dying.
    ResumeCompletion,
    /// Trainer stage with a B-4 checkpoint on disk and resume budget left:
    /// re-spawn the worker with --resume (it continues from the saved step).
    ResumeTrainer,
    /// Terminal: the ledger may never mutate.
    Terminal,
}

/// Pure mapper so the orphan contract stays testable (no trainer artifacts
/// known: assume the worst).
fn orphan_action(status: &str) -> OrphanAction {
    orphan_action_with_artifacts(status, false)
}

/// Artifact-aware orphan decision. A trainer-stage record whose job tree
/// already holds the trainer's `done.json` is NOT a lost run: the child
/// finished on its own and its artifacts (peft/, done.json) are on disk, so
/// the completion pipeline re-enters the deterministic convert → eval arc
/// under the record's declared gates (a forward-only jump the ledger allows).
/// Loss decisions require independent proof of exit; silence is not proof.
fn orphan_action_with_artifacts(status: &str, trainer_done: bool) -> OrphanAction {
    orphan_action_with_recovery(status, trainer_done, false, false)
}

/// Track B-4: the recovery-aware orphan decision. A lost trainer with a
/// checkpoint on disk and resume budget remaining RESUMES instead of dying;
/// a pre-checkpoint loss (before the first saved step) still fails honestly.
fn orphan_action_with_recovery(
    status: &str,
    trainer_done: bool,
    checkpoint_present: bool,
    resumes_available: bool,
) -> OrphanAction {
    match status {
        JOB_STATUS_QUEUED | JOB_STATUS_PREPARING | JOB_STATUS_TRAINING => {
            if trainer_done {
                OrphanAction::ResumeCompletion
            } else if checkpoint_present && resumes_available {
                OrphanAction::ResumeTrainer
            } else {
                OrphanAction::FailTrainerLost
            }
        }
        JOB_STATUS_CONVERTING | JOB_STATUS_EVALUATING => OrphanAction::ResumeCompletion,
        _ => OrphanAction::Terminal,
    }
}

// Windows denies a second open until the last duplicate handle closes. Pass
// an empty file as the worker's EOF stdin so the share denial already exists
// at process creation and survives a desktop crash. Never unlink this file.
// This lease covers the installation's jobs tree independently of ledger scans.
#[cfg(windows)]
pub(crate) fn trainer_lease(root: &std::path::Path) -> Result<std::fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = training_jobs_root(&root.display().to_string());
    crate::local_install::private_dir(&dir)?;
    let path = dir.join("trainer.lease");
    crate::local_install::checked_path(&path)?;
    let lease = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
        .map_err(|e| format!("Training deferred: trainer lease busy or inaccessible: {e}"))?;
    if lease.metadata().map_err(|e| e.to_string())?.len() != 0 {
        return Err("Training deferred: invalid trainer lease".into());
    }
    Ok(lease)
}

#[cfg(not(windows))]
pub(crate) fn trainer_lease(_root: &std::path::Path) -> Result<std::fs::File, String> {
    Err("Training unavailable: Windows lease and child supervision required.".into())
}

// A surviving worker holds trainer.lease. For legacy workers mere silence,
// a checkpoint or an arbitrary JSON object is not evidence of success.
fn verify_trainer_result(
    dir: &std::path::Path,
    job: &str,
    require_receipt: bool,
) -> Result<(), String> {
    let path = dir.join("done.json");
    crate::local_install::checked_path(&path)?;
    let file = match std::fs::File::open(path) {
        Err(e) if !require_receipt && e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        other => other.map_err(|e| format!("trainer receipt unavailable: {e}"))?,
    };
    use std::io::Read;
    let mut bytes = Vec::new();
    file.take(1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 1024 * 1024 {
        return Err("oversized trainer receipt".into());
    }
    let done: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let ok = |key: &str| done.get(key).is_none_or(|v| v.as_bool() == Some(true));
    let bound = done["job_id"].as_str() == Some(job);
    let status = done["status"].as_str();
    let success = matches!(status, Some("completed" | "success" | "ok" | "done"));
    if !done.is_object()
        || !ok("success")
        || !ok("ok")
        || (done.get("job_id").is_some() && !bound)
        || (done.get("status").is_some() && !success)
        || !done["error"].is_null()
        || done.get("exit_code").is_some_and(|v| v.as_i64() != Some(0))
        || ["failed", "cancelled", "canceled"]
            .iter()
            .any(|k| done.get(*k).is_some_and(|v| v.as_bool() != Some(false)))
        || (require_receipt
            && !(bound && (success || done["success"] == true || done["ok"] == true)))
    {
        return Err("trainer success is not confirmed for this job".into());
    }
    Ok(())
}

fn unresolved_trainer(root: &std::path::Path, jobs: &[TrainingJobRecord]) -> bool {
    let dir = training_jobs_root(&root.display().to_string());
    jobs.iter().any(|j| {
        orphan_action(&j.status) == OrphanAction::FailTrainerLost
            && verify_trainer_result(&dir.join(&j.job_id), &j.job_id, true).is_err()
    })
}

pub fn live_job_info() -> Option<(String, String)> {
    live_slot()
        .lock()
        .unwrap()
        .as_ref()
        .map(|j| (j.job_id.clone(), j.started_at.clone()))
}

/// The job scratch tree (NOT inside the runtime leaf; a leaf stays exactly
/// its manifest).
pub fn training_jobs_root(vault_root: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(vault_root)
        .join("LEARNING")
        .join("training-jobs")
}

/// Adapters land in the package tree LEARNING/adapters (deliberately OUTSIDE
/// the MODELS tree: unlisted binary discovery would confuse the model list;
/// the adapter is registry-served via its recorded path).
pub fn adapters_root(vault_root: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(vault_root)
        .join("LEARNING")
        .join("adapters")
}

pub fn sha256_file(path: &std::path::Path) -> Result<String, String> {
    crate::llama::ModelManager::sha256_file_runtime(path).map(|h| h.to_lowercase())
}

fn verify_pinned_base_artifact(
    path: &std::path::Path,
    expected_sha256: &str,
) -> Result<(), String> {
    let actual = sha256_file(path).map_err(|e| {
        format!(
            "could not hash pinned base artifact {}: {e}",
            path.display()
        )
    })?;
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "pinned base artifact changed: expected SHA-256 {}, found {}",
            expected_sha256, actual
        ));
    }
    Ok(())
}

async fn verify_pinned_base_artifact_async(
    path: std::path::PathBuf,
    expected_sha256: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        verify_pinned_base_artifact(&path, &expected_sha256)
    })
    .await
    .map_err(|e| format!("base-integrity worker failed: {e}"))?
}

// ---------------------------------------------------------------------------
// The pipeline
// ---------------------------------------------------------------------------

pub struct StartJobInputs {
    pub workspace: String,
    pub dataset_id: String,
    pub base_artifact_path: String,
    /// Backend registry id, None = auto-resolve (Track B-1). Selection is
    /// never silent: the resolved id is written into the job record.
    pub backend_id: std::option::Option<String>,
    /// Live machine measurements (the command layer runs
    /// `provisioning_probe::probe` + `llama::available_commit_bytes` at call
    /// time, the same honest sources the admission probe lane uses).
    pub admission: crate::training_admission::TrainingAdmissionInputs,
    /// The serving config template (conditions contract: the eval compares
    /// over THIS lane's context/backend).
    pub serving_template: crate::llama::ModelConfig,
    pub model_busy: bool,
}

/// The one honest veto when the conditions contract is violated at TRAIN
/// start (defect #9, live-caught 2026-11-10: the run #6 start landed 11 s
/// after the boot ladder's auto-load began, and the entry-time lane check
/// predated the boot's manager lock, so a mid-load 12B slipped the gate and
/// sat on the VRAM the end-of-run eval needs). A resident lane never
/// "finishes", so the guidance is the actual path out: stop the model.
pub const MODEL_BUSY_VETO: &str = "conditions contract: the desktop model is serving or loading — training refuses to run while a model is resident, because the run's end-of-run eval needs the VRAM. Stop the desktop model in the Model panel, then start training again.";

/// Everything the start gate needs that does NOT touch the vault: the
/// workspace law, the single-job invariant, the conditions contract, the G3
/// consent store (file), the FULL runtime-leaf verify (31k entries hashed),
/// and the base artifact digest (7+ GB hashed). The start command runs this
/// BEFORE taking the vault state lock — live-caught 2026-11-10: holding the
/// one vault lock across these multi-minute hashes froze every vault command
/// in the UI and could wedge the post-spawn record save under poll contention
/// for good.
pub struct StartPreflight {
    refreshed: crate::training_admission::TrainingAdmissionInputs,
    pub runtime: training_runtime::TrainerRuntimeResolved,
    pub base_facts: model_compat::BaseFacts,
    pub consent: crate::training_admission::WorkloadConsentRecord,
    /// The backend registry row this job was admitted under (Track B-1).
    pub backend: &'static crate::training_backends::TrainingBackendEntry,
}

pub(crate) fn precheck_training_base_shape(
    vault_root: &std::path::Path,
    base_path: &std::path::Path,
    artifact_label: &str,
) -> Result<(), String> {
    let leaf_root = training_runtime::verify_base_config(&vault_root.display().to_string())?;
    let leaf_dims = model_compat::read_leaf_base_dims(&leaf_root)?;
    let metadata = crate::gguf_meta::read_metadata(base_path)?;
    model_compat::verify_artifact_trains_leaf_base(&metadata, &leaf_dims, artifact_label)
}

// The command's initial sample predates two potentially multi-minute hashes.
// Keep this synchronous preflight outside both locks. A separate thread lets
// the bounded async probe run without nesting block_on in Tauri's runtime.
fn refreshed_resources(
    root: &std::path::Path,
) -> Result<crate::training_admission::TrainingAdmissionInputs, String> {
    let root = root.to_path_buf();
    std::thread::Builder::new()
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("training probe runtime failed: {e}"))?;
            let device = rt.block_on(crate::provisioning_probe::probe(&root));
            let measured = |o: &unoone_model_admission::Observation<u64>| match o {
                unoone_model_admission::Observation::Detected(v) => Some(*v),
                _ => None,
            };
            Ok(crate::training_admission::TrainingAdmissionInputs {
                total_ram_bytes: measured(&device.total_ram_bytes),
                available_ram_bytes: measured(&device.available_ram_bytes),
                commit_available_bytes: crate::llama::available_commit_bytes(),
                free_vram_bytes: measured(&device.available_vram_bytes),
                usable_storage_bytes: measured(&device.usable_storage_bytes),
                ..Default::default()
            })
        })
        .map_err(|e| format!("training probe thread failed: {e}"))?
        .join()
        .map_err(|_| "training probe failed".to_string())?
}

fn require_training_scope(available: bool, workspace: &str) -> Result<(), String> {
    if !available {
        return Err("Local training is unavailable in this build.".into());
    }
    if workspace != learning_corrections::WORKSPACE_PERSONAL {
        return Err("G5: training requires the personal workspace; company and unknown workspaces cannot train.".into());
    }
    Ok(())
}

pub fn preverify_training_start(
    vault_root: &std::path::Path,
    inputs: &StartJobInputs,
) -> Result<StartPreflight, String> {
    // G5: the company workspace NEVER trains.
    require_training_scope(crate::beta_scope::LOCAL_TRAINING, &inputs.workspace)?;
    // Single-job invariant.
    if live_job_info().is_some() || any_completion_in_flight() {
        return Err(
            "Training is active or a prior job awaits recovery; only one job may run at a time."
                .into(),
        );
    }
    // Conditions contract: a busy model lane refuses (both eval legs run a
    // scratch manager on this machine's own measured resources).
    if inputs.model_busy {
        return Err(MODEL_BUSY_VETO.into());
    }
    // G3: the exact workload-consent record must be live.
    let consent_store = TrainingWorkloadConsentStore::open(vault_root)
        .map_err(|e| format!("workload-consent store unreachable: {}", e))?;
    let consent = consent_store
        .current()
        .map_err(|e| format!("workload-consent read failed: {}", e))?;
    let Some(consent) = consent else {
        return Err(
            "G3: the long-running-workload consent is not granted. Open the Training tab and grant the training consent sentence first; nothing here trains without it.".into(),
        );
    };
    // Cheap, signed-shape preflight FIRST. A mismatch is knowable from the
    // GGUF header and the trainer's signed base/config.json; reject it before
    // hashing all 21k runtime files or the multi-GB model. This is only an
    // early refusal: compatible candidates still pass the full runtime and
    // full artifact digest checks below, and the shape is re-read afterward.
    let base_path = std::path::PathBuf::from(&inputs.base_artifact_path);
    if !base_path.exists() {
        return Err(format!(
            "base artifact missing: {}",
            inputs.base_artifact_path
        ));
    }
    precheck_training_base_shape(vault_root, &base_path, &inputs.base_artifact_path)
        .map_err(|e| format!("trainer compatibility precheck failed: {e}"))?;

    // The full signed runtime verification and model digest remain mandatory
    // before any job record or worker process can be created.
    let runtime = training_runtime::verify_runtime_full(&vault_root.display().to_string())
        .map_err(|e| format!("trainer runtime not verified: {}", e))?;
    let base_facts = model_compat::base_facts_from_artifact(&base_path)?;
    // Cure #10 (live-caught 2026-11-10, runs #6/#7): repeat the compatibility
    // check against the fully verified trainer leaf and the post-hash header.
    let leaf_dims = model_compat::read_leaf_base_dims(std::path::Path::new(&runtime.leaf_root))?;
    let meta = crate::gguf_meta::read_metadata(&base_path)?;
    model_compat::verify_artifact_trains_leaf_base(&meta, &leaf_dims, &inputs.base_artifact_path)?;
    // Track B-1 backend registry: the start either names its backend or
    // refuses; auto-resolve consults the machine's measured VRAM (an honest
    // capability fact, not a free-RAM gate).
    let refreshed = refreshed_resources(vault_root)?;
    let vram_gib = refreshed
        .free_vram_bytes
        .map(|v| v as f64 / (1024.0 * 1024.0 * 1024.0));
    let backend = crate::training_backends::resolve_backend(inputs.backend_id.as_deref(), vram_gib)
        .map_err(|e| format!("backend registry: {e}"))?;
    Ok(StartPreflight {
        refreshed,
        consent,
        base_facts,
        runtime,
        backend,
    })
}

/// Gate-and-start, VAULT SECTION: the caller has already run
/// `preverify_training_start` (lock-free), so this function touches ONLY
/// vault state and the local scratch — its entire duration is bounded by
/// seconds, never by file hashing. Returns the fresh job record with
/// status QUEUED→PREPARING notes; the training child itself runs detached
/// and progress is polled via `learning_training_status`.
pub fn start_training_job(
    vault: &mut Vault,
    vault_root: &std::path::Path,
    inputs: &StartJobInputs,
    pre: &StartPreflight,
) -> Result<TrainingJobRecord, String> {
    // Cheap re-checks (state can have moved since the preflight; these are
    // sub-microsecond reads, never heavy).
    require_training_scope(crate::beta_scope::LOCAL_TRAINING, &inputs.workspace)?;
    let lease = trainer_lease(vault_root)?;
    if live_job_info().is_some()
        || any_completion_in_flight()
        || load_job_records_from_vault(vault_root, vault)
            .iter()
            .any(|j| !j.is_terminal())
    {
        return Err(
            "Training is active or a prior job awaits recovery; only one job may run at a time."
                .into(),
        );
    }
    if inputs.model_busy {
        return Err(MODEL_BUSY_VETO.into());
    }
    // Cure #10 re-check (defect #9's TOCTOU discipline: the artifact on
    // disk can move between the preflight and this re-entry — the start
    // command's heavy preverify runs BEFORE this code; a swapped artifact
    // must not slip a shape-mismatched run through). Header-parse only,
    // sub-millisecond.
    {
        let base_path_recheck = std::path::PathBuf::from(&inputs.base_artifact_path);
        let leaf_dims =
            model_compat::read_leaf_base_dims(std::path::Path::new(&pre.runtime.leaf_root))?;
        let meta = crate::gguf_meta::read_metadata(&base_path_recheck)?;
        model_compat::verify_artifact_trains_leaf_base(
            &meta,
            &leaf_dims,
            &inputs.base_artifact_path,
        )?;
    }
    let consent = &pre.consent;
    let runtime = &pre.runtime;
    let base_facts = &pre.base_facts;
    let base_path = std::path::PathBuf::from(&inputs.base_artifact_path);
    // The dataset manifest.
    let manifest = crate::learning_dataset::load_dataset_manifests_from_vault(vault_root, vault)
        .into_iter()
        .find(|m| m.dataset_id == inputs.dataset_id)
        .ok_or_else(|| {
            format!(
                "dataset '{}' is not registered in this vault",
                inputs.dataset_id
            )
        })?;
    if manifest.status != crate::learning_dataset::DATASET_STATUS_READY {
        return Err(format!("dataset '{}' is not 'ready'", inputs.dataset_id));
    }
    if manifest.workspace != inputs.workspace {
        return Err(format!(
            "dataset '{}' belongs to the '{}' workspace; the job was asked for '{}'",
            inputs.dataset_id, manifest.workspace, inputs.workspace
        ));
    }
    if manifest.base_sha256 != base_facts.base_sha256 {
        return Err(format!(
            "dataset '{}' declares base {}… but the artifact digest is {}… — digest identity is the law",
            inputs.dataset_id,
            &manifest.base_sha256[..12],
            &base_facts.base_sha256[..12]
        ));
    }
    // Re-derive rows and the partition; drift refuses honestly.
    let rows = crate::learning_dataset::collect_rows_from_vault(
        vault_root,
        vault,
        inputs.workspace.as_str(),
    );
    let (train_rows, eval_rows) = crate::learning_dataset::rederive_partitions(&manifest, rows)?;
    // A1 dataset admission (2026-11-12, QLoRA research memo): the
    // re-derived partition must be able to TEACH — row floors, duplicate
    // share, row-length sanity, and a non-empty holdout. Pure refusal
    // BEFORE the machine admission: a 2-row or duplicate-heavy dataset
    // fails in seconds with reasons (run-8 failure class), never after
    // hours of training and an honest-but-late eval rejection.
    let dataset_verdict =
        crate::training_dataset_admission::dataset_admission(&train_rows, &eval_rows);
    let mut dataset_json = serde_json::to_value(&dataset_verdict).map_err(|e| e.to_string())?;
    dataset_json["snapshot_sha256"] = serde_json::json!(&manifest.snapshot_sha256);
    if !dataset_verdict.admitted {
        return Err(format!(
            "dataset admission REFUSED (A1): {}",
            crate::training_dataset_admission::verdict_refusal(&dataset_verdict)
        ));
    }
    // Admission (7 gates, refreshed after preverification; the artifact
    // size is re-measured HERE from the verified artifact path itself).
    let mut admission_inputs = pre.refreshed.clone();
    admission_inputs.weights_bytes = std::fs::metadata(&base_path).map(|m| m.len()).unwrap_or(0);
    let _grant =
        TrainingWorkloadConsentStore::open(vault_root)?.guard_current(&consent.consented_at)?;
    admission_inputs.workload_consent_granted = true;
    let weights_bytes = admission_inputs.weights_bytes;
    if weights_bytes == 0 {
        return Err("the base artifact's measured size is zero — admission cannot run on an unmeasured artifact".into());
    }
    let verdict = crate::training_admission::training_admission(&admission_inputs);
    let admission_json = serde_json::to_value(&verdict).unwrap_or(serde_json::Value::Null);
    if !verdict.admitted {
        return Err(format!(
            "training admission REFUSED: {}",
            verdict
                .gates
                .iter()
                .filter(|g| g.status != crate::training_admission::GateStatus::Pass)
                .map(|g| format!("{}: {:?}", g.name, g.status))
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    // Staging: the job's dataset files (scratch tree, honest plain-text
    // training material the owner approved via the dataset).
    let created_at = now_iso();
    let record = TrainingJobRecord {
        kind: TRAINING_JOB_KIND.to_string(),
        schema: TRAINING_JOB_SCHEMA,
        job_id: job_id(
            &manifest.dataset_id,
            &base_facts.base_sha256,
            &consent.consented_at,
            &created_at,
        ),
        dataset_id: manifest.dataset_id.clone(),
        base_sha256: base_facts.base_sha256.clone(),
        base_artifact_path: inputs.base_artifact_path.clone(),
        workspace: inputs.workspace.clone(),
        status: JOB_STATUS_PREPARING.to_string(),
        consented_at: consent.consented_at.clone(),
        admission: admission_json,
        dataset_admission: Some(dataset_json),
        overfit_tripwire: None,
        serving_template: Some(inputs.serving_template.clone()),
        backend_id: pre.backend.id.to_string(), // Track B-1: never silent
        stage_notes: Vec::new(),
        evaluation_input_sha256: None,
        adapter_sha256: None,
        adapter_path: None,
        adapter_gguf_sha256: None,
        eval_verdict: None,
        loss_tail: None,
        created_at: created_at.clone(),
        updated_at: created_at.clone(),
        finished_at: None,
    };
    // Stage the job's dataset files into the job scratch tree, persist the
    // PREPARING record, and only then spawn the worker (detached; progress
    // through progress.jsonl).
    let job_dir = training_jobs_root(&vault_root.display().to_string()).join(&record.job_id);
    // trainer_lease already prepared and verified the private parent.
    crate::local_install::claim_private_dir(&job_dir)?;
    if let Err(e) = stage_dataset_files(&job_dir, &train_rows, &eval_rows) {
        let _ = std::fs::remove_dir_all(&job_dir);
        return Err(e);
    }
    // The record's FIRST vault write happens BEFORE the child exists.
    // Live-caught 2026-11-10 (runs #3/#4): when the first persistence sat
    // behind the spawn, a process death or vault-lock starvation in that
    // window left a fully-trained run INVISIBLE — the orphan lane only acts
    // on records the vault holds. A record that exists from the moment the
    // scratch is staged can always be honestly advanced or honestly failed,
    // whatever happens to this process afterwards.
    let mut persisted = record.clone();
    persisted.push_note(format!(
        "queued→preparing: dataset '{}' staged ({} train rows, {} held-out rows), runtime verified ({} entries), admission PASS",
        record.dataset_id, train_rows.len(), eval_rows.len(), runtime.entries
    ));
    if let Err(e) = save_job_record_to_vault(vault, vault_root, &persisted) {
        let _ = std::fs::remove_dir_all(&job_dir);
        return Err(e);
    }
    let vram_budget_gib = admission_inputs
        .free_vram_bytes
        .map(|v| v as f64 / (1024.0 * 1024.0 * 1024.0));
    match spawn_training_child(
        runtime,
        &job_dir,
        &record.job_id,
        vram_budget_gib.map(|gib| (gib, &lease)),
    ) {
        Ok(child) => {
            // The live slot is taken AFTER the child exists: no second job
            // can ever race the spawn.
            {
                let mut live = live_slot().lock().unwrap();
                *live = Some(LiveJob {
                    job_id: record.job_id.clone(),
                    cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    started_at: created_at.clone(),
                    child: Some(child),
                    _lease: lease,
                });
            }
            // Append the child-launched fact to the already-persisted record;
            // advancement happens in the status poll (`learning_training_status`).
            persisted.status = JOB_STATUS_TRAINING.to_string();
            persisted.push_note("preparing→training: trainer child launched".into());
            let _ = save_job_record_to_vault(vault, vault_root, &persisted);
            Ok(persisted)
        }
        Err(spawn_err) => {
            // Spawn failed: clean the scratch tree, release nothing (the
            // slot was never taken), and leave the honest failed record —
            // the run never started, and the runs card carries evidence.
            let _ = std::fs::remove_dir_all(&job_dir);
            persisted.status = JOB_STATUS_FAILED.to_string();
            persisted.push_note(format!("trainer child failed to launch: {}", spawn_err));
            persisted.finished_at = Some(now_iso());
            let _ = save_job_record_to_vault(vault, vault_root, &persisted);
            Err(spawn_err)
        }
    }
}

/// Write the two dataset files the trainer consumes: `dataset.jsonl` (the
/// TRAIN partition) and `eval_holdout.jsonl` (held out, NEVER trained on).
/// Content mirrors the vault rows byte-for-byte (the digests already exist).
fn stage_dataset_files(
    job_dir: &std::path::Path,
    train_rows: &[crate::learning_dataset::DatasetRow],
    eval_rows: &[crate::learning_dataset::DatasetRow],
) -> Result<(), String> {
    std::fs::create_dir_all(job_dir).map_err(|e| format!("job scratch create failed: {}", e))?;
    // The TRAIN file is the trainer's input (the child also receives the
    // base material from the runtime leaf).
    write_jsonl(&job_dir.join("dataset.jsonl"), train_rows)?;
    // The worker sees the job directory, including the validation file.
    // The independent eval harness uses fixed pre-registered prompts.
    write_jsonl(&job_dir.join("eval_holdout.jsonl"), eval_rows)?;
    Ok(())
}

fn write_jsonl(
    path: &std::path::Path,
    rows: &[crate::learning_dataset::DatasetRow],
) -> Result<(), String> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("{}: {}", path.display(), e))?;
    for row in rows {
        let line =
            serde_json::to_string(row).map_err(|e| format!("dataset row encode failed: {}", e))?;
        f.write_all(line.as_bytes())
            .and_then(|_| f.write_all(b"\n"))
            .map_err(|e| format!("{}: {}", path.display(), e))?;
    }
    f.sync_all().map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The worker lane: spawn, poll, advance, cancel
// ---------------------------------------------------------------------------

/// The TRAIN leaf's python interpreter + worker script paths.
fn worker_paths(
    runtime: &training_runtime::TrainerRuntimeResolved,
) -> (std::path::PathBuf, std::path::PathBuf) {
    let root = std::path::PathBuf::from(&runtime.leaf_root);
    (
        root.join(&runtime.python_exe),
        root.join(&runtime.worker_py),
    )
}

/// Spawn the isolated trainer child (same CREATE_NO_WINDOW discipline the
/// console child + audio lane live under). stdout/stderr append into the
/// job logs; the worker's structured progress stream is `progress.jsonl`.
#[cfg(windows)]
fn spawn_training_child(
    runtime: &training_runtime::TrainerRuntimeResolved,
    job_dir: &std::path::Path,
    job_id: &str,
    admission: Option<(f64, &std::fs::File)>,
) -> Result<std::process::Child, String> {
    use std::os::windows::process::CommandExt;
    let (python, worker) = worker_paths(runtime);
    if !python.exists() {
        return Err(format!("trainer interpreter missing: {}", python.display()));
    }
    if !worker.exists() {
        return Err(format!("trainer worker missing: {}", worker.display()));
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(job_dir.join("job.log"))
        .map_err(|e| format!("job log open failed: {}", e))?;
    let err_log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(job_dir.join("job.err.log"))
        .map_err(|e| format!("job err log open failed: {}", e))?;
    let mut cmd = std::process::Command::new(python);
    cmd.arg(&worker)
        .arg("--job-dir")
        .arg(job_dir)
        .arg("--job-id")
        .arg(job_id);
    // Track B-2 (SmartTrain): the worker's warmup-backward preflight veto
    // ceiling is the machine's MEASURED free VRAM at admission — a CUDA
    // resource the training genuinely needs; free RAM is never an input.
    let (gib, lease) = admission
        .filter(|(g, _)| g.is_finite() && *g > 0.0)
        .ok_or("Training requires a measured VRAM ceiling; automatic resume is not qualified.")?;
    cmd.arg("--smarttrain-vram-budget-gib")
        .arg(format!("{gib:.9}"));
    cmd.stdout(std::process::Stdio::from(log))
        .stderr(std::process::Stdio::from(err_log))
        .stdin(std::process::Stdio::from(lease.try_clone().map_err(
            |e| format!("trainer lease duplication failed: {e}"),
        )?))
        .env("PYTHONIOENCODING", "utf-8")
        // The trainer never reaches the network: the runtime leaf is
        // self-contained and the worker runs with the offline env pins.
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .creation_flags(0x08000000); // CREATE_NO_WINDOW
    cmd.spawn()
        .map_err(|e| format!("trainer child spawn failed: {}", e))
}

#[cfg(not(windows))]
fn spawn_training_child(
    _runtime: &training_runtime::TrainerRuntimeResolved,
    _job_dir: &std::path::Path,
    _job_id: &str,
    _admission: Option<(f64, &std::fs::File)>,
) -> Result<std::process::Child, String> {
    Err("Training unavailable: Windows lease and child supervision required.".into())
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct JobPollOutcome {
    pub status_changed: bool,
    pub job_id: String,
    pub new_status: String,
    pub notes: Vec<String>,
    pub loss_tail: Option<serde_json::Value>,
}

/// Shared-vault handle: Tauri holds the vault in `Arc<Mutex<Option<Vault>>>`,
/// so the completion pipeline runs as a detached task over a CLONED Arc and
/// takes only short per-step locks — never a guard across an await.
pub(crate) type VaultArc = std::sync::Arc<std::sync::Mutex<Option<Vault>>>;

pub(crate) fn with_vault<T>(
    vault: &VaultArc,
    f: impl FnOnce(&mut Vault) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = vault
        .lock()
        .map_err(|e| format!("state lock error: {}", e))?;
    let Some(v) = guard.as_mut() else {
        return Err("Vault is not unlocked".into());
    };
    f(v)
}

/// Request a cooperative cancel of the live job (training lanes only; the
/// convert/eval pipeline stages are bounded and finish on their own).
pub fn set_cancel_requested() -> Result<(), String> {
    let live = live_slot().lock().unwrap();
    let Some(live) = live.as_ref() else {
        return Err("no live training job to cancel".into());
    };
    if live.child.is_none() {
        return Err(
            "Trainer already reaped; conversion and evaluation cannot be cancelled.".into(),
        );
    }
    live.cancel
        .store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

// Acquire the installation lease BEFORE selecting a job. Never turn an
// unresolved trainer into a failed job (which would delete staged inputs).
fn reserve_orphan(
    vault: &VaultArc,
    vault_root: &std::path::Path,
) -> Result<Option<(String, std::fs::File)>, String> {
    with_vault(vault, |v| {
        if live_job_info().is_some() || any_completion_in_flight() {
            return Ok(None);
        }
        // Idle polls must not create scratch or run Windows ACL checks. This
        // hint can only skip work; re-read under the lease before acting.
        if !load_job_records_from_vault(vault_root, v)
            .iter()
            .any(|j| !j.is_terminal())
        {
            return Ok(None);
        }
        let lease = trainer_lease(vault_root)?;
        let jobs = load_job_records_from_vault(vault_root, v);
        if unresolved_trainer(vault_root, &jobs) {
            return Err(
                "Training deferred: prior trainer exit unconfirmed. Staged data retained.".into(),
            );
        }
        Ok(jobs
            .into_iter()
            // Every trainer stage now has its final artifact. Only those
            // stages and the two post-trainer stages may enter completion.
            .find(|j| orphan_action(&j.status) != OrphanAction::Terminal)
            .filter(|j| mark_completion_in_flight(&j.job_id))
            .map(|j| (j.job_id, lease)))
    })
}

fn resume_orphaned_jobs(
    vault: &VaultArc,
    vault_root: &std::path::Path,
    model_busy: bool,
) -> Vec<String> {
    if model_busy {
        return Vec::new();
    }
    let (job, lease) = match reserve_orphan(vault, vault_root) {
        Ok(Some(reservation)) => reservation,
        Ok(None) => return Vec::new(),
        Err(reason) => return vec![reason],
    };
    let note = format!("resumed the completion pipeline (convert → eval) for job {job}");
    let vault = vault.clone();
    let root = vault_root.to_path_buf();
    tauri::async_runtime::spawn(async move {
        complete_reserved(vault, root, job, false, lease).await;
    });
    vec![note]
}

// Original and recovered jobs must share the same failure cleanup.
async fn complete_reserved(
    vault: VaultArc,
    root: std::path::PathBuf,
    job: String,
    model_busy: bool,
    lease: std::fs::File,
) {
    if let Err(e) = run_completion_pipeline(&vault, &root, &job, model_busy, &lease).await {
        let _ = finish_failed(&vault, &root, &job, format!("pipeline error: {e}"));
    }
    completion_finished(&job);
}

/// Poll the live job: reap the child when it exits. On a clean exit the
/// completion pipeline (convert → evaluate → register-on-PASS) runs as a
/// DETACHED task over a cloned vault Arc, so advancement never depends on
/// the Training tab being open and no vault lock is held across an await.
pub(crate) async fn poll_training_job(
    vault: &VaultArc,
    vault_root: &std::path::Path,
    model_busy: bool,
) -> Result<JobPollOutcome, String> {
    // Product availability permits supervision and gated completion, never an
    // automatic trainer respawn (AUTO_RESUME_QUALIFIED remains false).
    // Unavailable builds keep history without a lease or scratch writes.
    if !crate::beta_scope::LOCAL_TRAINING {
        return Ok(JobPollOutcome {
            status_changed: false,
            job_id: String::new(),
            new_status: String::new(),
            notes: vec!["Training history only; local training unavailable.".into()],
            loss_tail: None,
        });
    }
    // 1. Child reap + cancel handling under the live-slot lock.
    let exit = {
        let mut live = live_slot().lock().unwrap();
        let Some(live) = live.as_mut() else {
            // No live job: recover any orphaned record the last app-process
            // exit left behind (resume convert/eval, defer unresolved
            // trainer stages). The Training tab is the surface a user checks
            // after a restart, so the status poll is the resume trigger.
            // Recovery takes the vault and may clear a failed live job. Never
            // hold the live-slot mutex across either operation.
            drop(live);
            let orphan_notes = resume_orphaned_jobs(vault, vault_root, model_busy);
            let mut notes = vec!["no live job".to_string()];
            notes.extend(orphan_notes);
            return Ok(JobPollOutcome {
                status_changed: false,
                job_id: String::new(),
                new_status: String::new(),
                notes,
                loss_tail: None,
            });
        };
        let job_id = live.job_id.clone();
        if live.child.is_some() && live.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some(child) = live.child.as_mut() {
                let _ = child.kill();
                child
                    .wait()
                    .map_err(|e| format!("Trainer exit unconfirmed after cancel: {e}"))?;
            }
            let _ = live.child.take();
            Cancelled(job_id)
        } else {
            match live.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => {
                        let _ = live.child.take();
                        Exited(job_id, status.code().unwrap_or(-1))
                    }
                    Ok(None) => Running(job_id),
                    Err(e) => return Err(format!("Trainer exit unconfirmed: {e}")),
                },
                None => Running(job_id),
            }
        }
    };
    match exit {
        Running(job_id) => {
            let job_dir = training_jobs_root(&vault_root.display().to_string()).join(&job_id);
            Ok(JobPollOutcome {
                status_changed: false,
                job_id: job_id.clone(),
                new_status: JOB_STATUS_TRAINING.to_string(),
                notes: Vec::new(),
                loss_tail: read_loss_tail(&job_dir),
            })
        }
        Cancelled(job_id) => finish_cancelled(vault, vault_root, &job_id),
        Exited(job_id, code) => {
            match code {
                0 => {
                    // Mark the record before detaching (short, bounded write;
                    // the pipeline that follows writes its own stage notes).
                    if let Err(e) = with_vault(vault, |v| {
                        let mut record = load_one_job(v, vault_root, &job_id)
                            .ok_or("job record vanished at child exit")?;
                        record.status = JOB_STATUS_CONVERTING.to_string();
                        record.push_note(
                            "trainer child exited cleanly; completion (convert → eval) running detached".into(),
                        );
                        save_job_record_to_vault(v, vault_root, &record)
                    }) {
                        return finish_failed(
                            vault,
                            vault_root,
                            &job_id,
                            format!("completion handoff failed: {e}"),
                        );
                    }
                    // Detached completion: the task closes over a CLONED Arc,
                    // never borrows the command state, and survives the poll
                    // call — it runs even if the Training tab stays closed.
                    let vault2 = vault.clone();
                    let root2 = vault_root.to_path_buf();
                    let job2 = job_id.clone();
                    // Mark in flight so a concurrent orphan-resume scan never
                    // stacks a second pipeline for the same job in this process.
                    let duplicate = live_slot()
                        .lock()
                        .unwrap()
                        .as_ref()
                        .filter(|live| live.job_id == job2)
                        .and_then(|live| live._lease.try_clone().ok());
                    let Some(lease) = duplicate else {
                        return finish_failed(
                            vault,
                            vault_root,
                            &job2,
                            "trainer lease handoff failed".into(),
                        );
                    };
                    if !mark_completion_in_flight(&job2) {
                        return finish_failed(
                            vault,
                            vault_root,
                            &job2,
                            "completion lane busy".into(),
                        );
                    }
                    tauri::async_runtime::spawn(complete_reserved(
                        vault2, root2, job2, model_busy, lease,
                    ));
                    Ok(JobPollOutcome {
                        status_changed: true,
                        job_id,
                        new_status: JOB_STATUS_CONVERTING.to_string(),
                        notes: vec![
                            "trainer child exited cleanly; completion (convert → eval) running in the background".to_string(),
                        ],
                        loss_tail: None,
                    })
                }
                c => {
                    // B-4: a crashed child with a checkpoint on disk and
                    // resume budget left resumes INSTEAD of failing. The
                    // live slot stays held (this poll returned Running).
                    let job_dir =
                        training_jobs_root(&vault_root.display().to_string()).join(&job_id);
                    if AUTO_RESUME_QUALIFIED
                        && trainer_checkpoint_path(&job_dir).is_file()
                        && trainer_resumes_used(&job_dir) < TRAINER_MAX_RESUMES
                    {
                        match training_runtime::verify_runtime_hot(
                            &vault_root.display().to_string(),
                        ) {
                            Ok(runtime) => {
                                let attempt = trainer_reserve_resume(&job_dir);
                                match spawn_training_child(&runtime, &job_dir, &job_id, None) {
                                    Ok(child) => {
                                        let mut live = live_slot().lock().unwrap();
                                        if let Some(job) = live.as_mut() {
                                            if job.job_id == job_id {
                                                job.child = Some(child);
                                                job.cancel = std::sync::Arc::new(
                                                    std::sync::atomic::AtomicBool::new(false),
                                                );
                                            }
                                        }
                                        let _ = with_vault(vault, |v| {
                                            if let Some(mut record) =
                                                load_one_job(v, vault_root, &job_id)
                                            {
                                                record.push_note(format!(
                                                    "trainer child exited with code {c}; checkpoint-resume attempt {attempt}/{} spawned from the last saved step",
                                                    TRAINER_MAX_RESUMES
                                                ));
                                                let _ = save_job_record_to_vault(
                                                    v, vault_root, &record,
                                                );
                                            }
                                            Ok(())
                                        });
                                        return Ok(JobPollOutcome {
                                            status_changed: false,
                                            job_id: job_id.clone(),
                                            new_status: JOB_STATUS_TRAINING.to_string(),
                                            notes: vec![format!(
                                                "checkpoint-resume attempt {attempt} running (bounded)"
                                            )],
                                            loss_tail: read_loss_tail(&job_dir),
                                        });
                                    }
                                    Err(_e) => {}
                                }
                            }
                            Err(_e) => {}
                        }
                    }
                    finish_failed(
                        vault,
                        vault_root,
                        &job_id,
                        format!(
                            "trainer child exited with code {} (see the job logs); a failed job never registers anything",
                            c
                        ),
                    )
                }
            }
        }
    }
}

mod poll_state {
    pub enum ChildEnd {
        Running(String),
        Exited(String, i32),
        Cancelled(String),
    }
}
use poll_state::ChildEnd::{Cancelled, Exited, Running};

fn verify_frozen_snapshot(record: &TrainingJobRecord, actual: Option<&str>) -> Result<(), String> {
    let expected = record
        .dataset_admission
        .as_ref()
        .and_then(|a| a.get("snapshot_sha256")?.as_str())
        .filter(|digest| is_sha256_hex(digest))
        .ok_or("Job lacks frozen dataset provenance; completion refused.")?;
    if actual != Some(expected) {
        return Err("Job dataset snapshot changed; completion refused.".into());
    }
    Ok(())
}

fn verify_completion_dataset(
    v: &Vault,
    vault_root: &std::path::Path,
    record: &TrainingJobRecord,
) -> Result<(), String> {
    let manifest = crate::learning_dataset::load_dataset_manifests_from_vault(vault_root, v)
        .into_iter()
        .find(|m| {
            m.dataset_id == record.dataset_id
                && m.status == crate::learning_dataset::DATASET_STATUS_READY
                && m.workspace == record.workspace
                && m.base_sha256 == record.base_sha256
        })
        .ok_or("Dataset no longer registered; completion refused.")?;
    verify_frozen_snapshot(record, manifest.snapshot_sha256.as_deref())?;
    let live = crate::learning_dataset::collect_rows_from_vault(vault_root, v, &record.workspace);
    crate::learning_dataset::rederive_partitions(&manifest, live)?;
    Ok(())
}

// A valid receipt is not continuing authority. Recheck live eligibility at
// each expensive stage, including after conversion and on orphan re-entry.
// Keep vault → consent lock order; neither lock crosses an await.
fn enter_completion_stage(
    vault: &VaultArc,
    root: &std::path::Path,
    record: &TrainingJobRecord,
) -> Result<(), String> {
    with_vault(vault, |v| {
        verify_completion_dataset(v, root, record)?;
        let _grant =
            TrainingWorkloadConsentStore::open(root)?.guard_current(&record.consented_at)?;
        save_job_record_to_vault(v, root, record)
    })
}

/// Terminal pipeline when the trainer child exited cleanly:
/// 1. ask the worker (second leaf invocation) to convert the PEFT LoRA to a
///    GGUF LoRA (the leaf's pinned llama.cpp tool);
/// 2. run the pre-registered eval harness (baseline vs candidate);
/// 3. register the adapter in the vault registry ONLY on a PASS verdict.
async fn run_completion_pipeline(
    vault: &VaultArc,
    vault_root: &std::path::Path,
    job_id: &str,
    model_busy: bool,
    lease: &std::fs::File,
) -> Result<(), String> {
    let mut record: TrainingJobRecord = with_vault(vault, |v| {
        load_one_job(v, vault_root, job_id)
            .ok_or_else(|| format!("job record for {} vanished before completion", job_id))
    })?;
    let job_dir = training_jobs_root(&vault_root.display().to_string()).join(job_id);
    validate_job(&record)?;
    require_training_scope(crate::beta_scope::LOCAL_TRAINING, &record.workspace)?;
    if record.is_terminal() {
        return Err("job is not eligible for completion".into());
    }
    ensure_not_disqualified(&job_dir)?;
    // Orphan recovery must not convert or evaluate under a revoked grant.
    // Release before any await; recheck under the publication lock below.
    drop(TrainingWorkloadConsentStore::open(vault_root)?.guard_current(&record.consented_at)?);
    verify_trainer_result(
        &job_dir,
        job_id,
        orphan_action(&record.status) == OrphanAction::FailTrainerLost,
    )?;
    let runtime = training_runtime::verify_runtime_hot(&vault_root.display().to_string())
        .map_err(|e| format!("runtime re-verify before conversion failed: {}", e))?;
    let (python, worker) = worker_paths(&runtime);

    // --- CONVERSION -----------------------------------------------------
    // Stage-aware resume: the ledger is forward-only, so a record already on
    // `evaluating` (orphan-resume after an app-process exit) must RE-ENTER the
    // eval on the already-converted artifact — re-convert would demand the
    // illegal evaluating→converting move (caught live by the ledger on the
    // first naive resume attempt, 2026-11-09). Fresh runs and records parked
    // on `converting` take the conversion block.
    let adapter_gguf_path: std::path::PathBuf = if record.status == JOB_STATUS_EVALUATING {
        let candidate = job_dir.join("adapter.gguf");
        if !candidate.exists() {
            return finish_failed(
                    vault,
                    vault_root,
                    job_id,
                    "resume on 'evaluating' found no converted adapter artifact in the job scratch; the job registered nothing".into(),
                )
                .map(|_| ());
        }
        record.push_note(
            "resume: re-entering the pre-registered eval on the already-converted adapter artifact"
                .into(),
        );
        candidate
    } else {
        record.status = JOB_STATUS_CONVERTING.to_string();
        note_smarttrain_evidence(&job_dir, &mut record);
        record.push_note(
            "training→converting: invoking the leaf's pinned GGUF-LoRA conversion".into(),
        );
        enter_completion_stage(vault, vault_root, &record)?;
        // A failed/interrupted converter may have left a partial output.
        // A subsequent success must produce its own bytes, never reuse it.
        let previous = job_dir.join("adapter.gguf");
        crate::local_install::checked_path(&previous)?;
        if let Err(e) = std::fs::remove_file(previous) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("cannot clear stale converter output: {e}"));
            }
        }
        match convert_adapter_to_gguf(&python, &worker, lease, &job_dir).await {
            Ok(p) => p,
            Err(e) => {
                return finish_failed(
                    vault,
                    vault_root,
                    job_id,
                    format!("conversion failed: {}", e),
                )
                .map(|_| ());
            }
        }
    };
    crate::local_install::checked_path(&adapter_gguf_path)?;
    let expected_path = job_dir.join("adapter.gguf");
    crate::local_install::checked_path(&expected_path)?;
    if !adapter_gguf_path.is_file()
        || adapter_gguf_path
            .canonicalize()
            .map_err(|e| e.to_string())?
            != expected_path.canonicalize().map_err(|e| e.to_string())?
    {
        return Err("converter must return this job's adapter.gguf".into());
    }
    let adapter_gguf_sha = sha256_file(&adapter_gguf_path)
        .map_err(|e| format!("adapter GGUF digest failed: {}", e))?;

    if record.status == JOB_STATUS_EVALUATING
        && record.evaluation_input_sha256.as_deref() != Some(adapter_gguf_sha.as_str())
    {
        return Err(
            "Recovered candidate has no matching evaluation digest; registration refused.".into(),
        );
    }
    record.evaluation_input_sha256 = Some(adapter_gguf_sha.clone());

    // A training adapter is meaningful only over the exact base model whose
    // digest was consented to and recorded at job start. Recheck after the
    // trainer/converter and before either evaluation leg can accept it.
    if let Err(e) = verify_pinned_base_artifact_async(
        std::path::PathBuf::from(&record.base_artifact_path),
        record.base_sha256.clone(),
    )
    .await
    {
        finish_failed(
            vault,
            vault_root,
            job_id,
            format!("base integrity check before evaluation failed: {e}"),
        )?;
        return Ok(());
    }

    // --- EVALUATION (pre-registered sheet only) --------------------------
    record.status = JOB_STATUS_EVALUATING.to_string();
    record.push_note(format!(
        "converting→evaluating: adapter GGUF {}… ({} bytes) enters its pre-registered eval",
        &adapter_gguf_sha[..12],
        std::fs::metadata(&adapter_gguf_path)
            .map(|m| m.len())
            .unwrap_or(0)
    ));
    enter_completion_stage(vault, vault_root, &record)?;
    // Conditions contract: the eval runs under the OWNER'S serving config
    // recorded at job start (model-agnostic — the template keys on the
    // artifact digest, never a model name).
    let mut template = record
        .serving_template
        .clone()
        .unwrap_or_else(crate::llama::get_model_config);
    template.model_path = record.base_artifact_path.clone();
    // The eval harness clears all three prior binding fields, then pins
    // the candidate leg to the exact path and digests passed below.
    template.spec_type = None; // an adapter under speculation is a different lane; the conditions contract keeps the plain lane both legs
    template.spec_draft_model_path = None;
    let eval_cancel = inbharat_harness_core::CancellationToken::new();
    let eval = crate::training_eval::run_full_eval(
        &template,
        &adapter_gguf_path.display().to_string(),
        &adapter_gguf_sha,
        &record.base_sha256,
        &vault_root.display().to_string(),
        model_busy, // conditions contract: a concurrent heavy model process refuses the eval
        &eval_cancel,
    )
    .await
    .and_then(|outcome| {
        serde_json::to_value(&outcome)
            .map(|mut v| {
                // Keep the record bounded: the vault carries verdict + rows,
                // not the individual per-prompt observations.
                if let Some(map) = v.as_object_mut() {
                    map.remove("baseline");
                    map.remove("candidate");
                }
                v
            })
            .map_err(|e| e.to_string())
    });
    let eval_value: serde_json::Value = match eval {
        Ok(v) => v,
        Err(e) => {
            let _ = disqualify(&job_dir);
            // Write what the eval record can honestly say, then fail the job.
            let eval_record = crate::training_eval::eval_record_new(
                &record.base_sha256,
                &adapter_gguf_sha,
                &serde_json::json!({"verdict": "error", "error": e}),
                record.workspace.as_str(),
            );
            if let Ok(saved) = eval_record {
                with_vault(vault, |v| {
                    crate::training_eval::save_eval_record_to_vault(v, &saved)
                })
                .ok();
            }
            finish_failed(vault, vault_root, job_id, format!("eval failed: {}", e))?;
            return Ok(());
        }
    };
    let verdict_pass = eval_value
        .get("verdict_pass")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !verdict_pass {
        disqualify(&job_dir)?;
    }
    let verdict_summary = eval_value
        .get("verdict_summary")
        .and_then(|v| v.as_str())
        .unwrap_or("(no summary)")
        .to_string();
    let eval_record = crate::training_eval::eval_record_new(
        &record.base_sha256,
        &adapter_gguf_sha,
        &eval_value,
        record.workspace.as_str(),
    )?;
    with_vault(vault, |v| {
        crate::training_eval::save_eval_record_to_vault(v, &eval_record)
    })?;

    // --- VERDICT ----------------------------------------------------------
    record.eval_verdict = Some(eval_value.clone());
    record.loss_tail = read_loss_tail(&job_dir);
    // A4 overfit tripwire: measured over the trainer's loss series exactly
    // once the verdict exists — the memorization signature is recorded
    // verbatim whether the eval passes or rejects, so a PASS that the
    // tripwire flagged is never silently celebrated.
    let tripwire = measure_overfit_tripwire(&job_dir);
    record.overfit_tripwire = tripwire
        .as_ref()
        .map(|t| serde_json::to_value(t).unwrap_or(serde_json::Value::Null));
    if let Some(t) = &tripwire {
        if t.status != crate::training_tripwire::TripwireStatus::Clear {
            record.push_note(format!("evaluating→overfit_tripwire: {}", t.note));
        }
    }
    if !verdict_pass {
        // A rejected job registers NOTHING (honesty invariant 4). The
        // adapter is not registered, and its scratch tree — the adapter
        // included — is deleted immediately below. (2026-11-11 live audit:
        // an earlier note wording said the adapter "never will leave this
        // job's scratch tree", which was FALSE — clean_JOB_scratch removes
        // the tree, as measured on run 8. The corrected wording below states
        // the deletion this record's own next step performs.)
        record.status = JOB_STATUS_REJECTED.to_string();
        record.finished_at = Some(now_iso());
        record.push_note(format!(
            "evaluating→eval_rejected: {} — no registration; scratch deletion is attempted after this ledger write",
            verdict_summary
        ));
        with_vault(vault, |v| save_job_record_to_vault(v, vault_root, &record))?;
        clean_job_scratch(vault_root, job_id);
        clear_matching_live_job(job_id);
        return Ok(());
    }
    // The base may also change while the evaluation server is starting or
    // running. A passing eval must never register against a base that no
    // longer matches the start-time digest.
    if let Err(e) = verify_pinned_base_artifact_async(
        std::path::PathBuf::from(&record.base_artifact_path),
        record.base_sha256.clone(),
    )
    .await
    {
        record.push_note(format!("adapter registration refused: {e}"));
        with_vault(vault, |v| save_job_record_to_vault(v, vault_root, &record))?;
        finish_failed(
            vault,
            vault_root,
            job_id,
            format!("base integrity check before adapter registration failed: {e}"),
        )?;
        return Ok(());
    }
    // --- REGISTRATION (PASS only) -------------------------------------------
    let adapters_dir = adapters_root(&vault_root.display().to_string());
    crate::local_install::private_dir(&adapters_dir)?;
    let final_path = adapters_dir.join(format!("lora-{}.gguf", job_id));
    let final_sha = adapter_gguf_sha;
    let entry = model_compat::adapter_entry_new(
        &final_sha,
        &record.base_sha256,
        Some(format!("trained lora for dataset {}", record.dataset_id)),
        record.workspace.as_str(),
    )
    .map_err(|e| format!("adapter registry entry rejected: {}", e))?;
    record.adapter_sha256 = Some(final_sha.clone());
    record.adapter_path = Some(final_path.display().to_string());
    record.adapter_gguf_sha256 = Some(final_sha);
    record.status = JOB_STATUS_COMPLETED.to_string();
    record.finished_at = Some(now_iso());
    record.push_note(format!(
        "evaluating→completed: {} — adapter registered as {} (deleting a registry entry later never erases the weights; the UI says so)",
        verdict_summary, entry.adapter_id
    ));
    validate_job(&record)?;
    let mut staged = PendingAdapter::copy(&adapter_gguf_path, &final_path)?;
    if sha256_file(&final_path)? != entry.adapter_sha256 {
        return Err("Copied adapter differs from evaluated artifact; registration refused.".into());
    }
    with_vault(vault, |v| {
        let current =
            load_one_job(v, vault_root, job_id).ok_or("Job missing; registration refused.")?;
        if current.status != JOB_STATUS_EVALUATING
            || current.base_sha256 != record.base_sha256
            || current.dataset_id != record.dataset_id
            || current.consented_at != record.consented_at
            || current.workspace != record.workspace
            || current.dataset_admission != record.dataset_admission
            || current.evaluation_input_sha256 != record.evaluation_input_sha256
        {
            return Err("Job is no longer evaluating; registration refused.".into());
        }
        // Consent or eligibility may have changed during training/eval. Do
        // not silently publish an adapter derived from a revoked snapshot.
        verify_completion_dataset(v, vault_root, &record)?;
        let _grant =
            TrainingWorkloadConsentStore::open(vault_root)?.guard_current(&record.consented_at)?;
        ensure_not_disqualified(&job_dir)?;
        // Do not replace an earlier binding (including retired entries).
        // Both writes and compensation share one vault lock and consent guard.
        if model_compat::scan_adapter_entries(vault_root, v)
            .iter()
            .any(|(_, old)| old.adapter_id == entry.adapter_id)
        {
            return Err("adapter binding already exists; refusing replacement".into());
        }
        model_compat::save_adapter_entry_to_vault(v, vault_root, &entry)?;
        if let Err(e) = save_job_record_to_vault(v, vault_root, &record) {
            return match model_compat::remove_adapter_entry_from_vault(
                v,
                vault_root,
                &entry.adapter_id,
            ) {
                Ok(1) => Err(e),
                rollback => Err(format!("{e}; adapter rollback unconfirmed: {rollback:?}")),
            };
        }
        staged.committed = true;
        Ok(())
    })?;
    clean_job_scratch(vault_root, job_id);
    clear_matching_live_job(job_id);
    Ok(())
}

// Own only files created by this attempt. Refuse overwrite and remove
// partial copies on error, including hashing or vault failures.
struct PendingAdapter<'a> {
    path: &'a std::path::Path,
    committed: bool,
}

impl<'a> PendingAdapter<'a> {
    fn copy(src: &std::path::Path, path: &'a std::path::Path) -> Result<Self, String> {
        crate::local_install::checked_path(src)?;
        crate::local_install::checked_path(path)?;
        let mut input = std::fs::File::open(src).map_err(|e| e.to_string())?;
        let pending;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| format!("adapter publication refused: {e}"))?;
        pending = Self {
            path,
            committed: false,
        };
        let count = std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        if count == 0 {
            return Err("empty candidate adapter".into());
        }
        output.sync_all().map_err(|e| e.to_string())?;
        Ok(pending)
    }
}

impl Drop for PendingAdapter<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

/// Run the leaf's conversion: `worker.py convert` (the worker owns the
/// llama.cpp tool paths it was staged with). Returns the adapter GGUF path.
#[cfg(windows)]
async fn convert_adapter_to_gguf(
    python: &std::path::Path,
    worker: &std::path::Path,
    lease: &std::fs::File,
    job_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    use std::os::windows::process::CommandExt;
    // The converter is a blocking child; run it OFF the runtime's worker
    // threads so the detached pipeline never stalls the executor.
    let python = python.to_path_buf();
    let worker = worker.to_path_buf();
    let job_dir = job_dir.to_path_buf();
    let stdin = lease
        .try_clone()
        .map_err(|e| format!("converter lease duplication failed: {e}"))?;
    let output = tauri::async_runtime::spawn_blocking(move || {
        let mut child = std::process::Command::new(python)
            .stdin(std::process::Stdio::from(stdin))
            .arg(worker)
            .arg("convert")
            .arg("--job-dir")
            .arg(job_dir)
            .env("PYTHONIOENCODING", "utf-8")
            .env("HF_HUB_OFFLINE", "1")
            .env("TRANSFORMERS_OFFLINE", "1")
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("converter spawn failed: {}", e))?;
        let _job = match crate::llama::ModelJobTree::attach(&child) {
            Ok(job) => job,
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(String::from(
                    "Cannot supervise converter; conversion stopped",
                ));
            }
        };
        let output = crate::process_io::wait_child_with_deadline(
            child,
            std::time::Duration::from_secs(1800),
        )?;
        if output.stdout.len() >= 65536 {
            return Err(String::from(
                "Converter receipt too large; registration blocked",
            ));
        }
        Ok::<_, String>(output)
    })
    .await
    .map_err(|e| format!("converter join failed: {}", e))??;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "converter exit {}: stdout: {} | stderr: {}",
            output.status.code().unwrap_or(-1),
            stdout
                .trim()
                .chars()
                .rev()
                .take(600)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>(),
            stderr
                .trim()
                .chars()
                .rev()
                .take(600)
                .collect::<String>()
                .chars()
                .rev()
                .collect::<String>(),
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    // The worker prints the final line `ADAPTER=path`.
    let path = stdout
        .lines()
        .filter_map(|l| l.strip_prefix("ADAPTER="))
        .next_back()
        .map(std::path::PathBuf::from)
        .ok_or("converter produced no ADAPTER= line")?;
    if !path.exists() {
        return Err(format!(
            "converter named a missing file: {}",
            path.display()
        ));
    }
    Ok(path)
}

#[cfg(not(windows))]
async fn convert_adapter_to_gguf(
    _python: &std::path::Path,
    _worker: &std::path::Path,
    _lease: &std::fs::File,
    _job_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    Err("Training unavailable: Windows lease and child supervision required.".into())
}

/// The worker's loss/step tail (diagnostic evidence, recorded per the sheet).
fn read_loss_tail(job_dir: &std::path::Path) -> Option<serde_json::Value> {
    let path = job_dir.join("progress.jsonl");
    crate::provisioning::safe_regular_file(&path).ok()?;
    let content = std::fs::read_to_string(&path).ok()?;
    let last = content.lines().rfind(|l| !l.trim().is_empty())?;
    serde_json::from_str::<serde_json::Value>(last).ok()
}

/// Bounded point ceiling for the learning-progress series (the graph decimates
/// to this; first and last points always survive).
pub const MAX_LOSS_POINTS: usize = 240;

/// Bounded read of the worker's progress stream, decimated to
/// MAX_LOSS_POINTS rows carrying the numeric `key` ("loss" for the train
/// series, "val_loss" for the Track B-3 held-out series). Shared shape so
/// both series never drift in their honesty bounds.
fn read_progress_points(job_dir: &std::path::Path, key: &str) -> Vec<serde_json::Value> {
    let path = job_dir.join("progress.jsonl");
    let meta = match std::fs::metadata(&path) {
        Ok(m) if m.is_file() => m,
        _ => return Vec::new(),
    };
    const READ_CAP: u64 = 8 * 1024 * 1024;
    let content = if meta.len() > READ_CAP {
        let mut f = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(_) => return Vec::new(),
        };
        use std::io::{Read, Seek, SeekFrom};
        let mut buf = String::new();
        if f.seek(SeekFrom::End(-(READ_CAP as i64))).is_err() {
            return Vec::new();
        }
        if f.read_to_string(&mut buf).is_err() {
            return Vec::new();
        }
        buf
    } else {
        match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        }
    };
    let mut points: Vec<serde_json::Value> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|p| p.get(key).and_then(|v| v.as_f64()).is_some())
        .collect();
    if points.len() > MAX_LOSS_POINTS {
        let total = points.len();
        let mut decimated = Vec::with_capacity(MAX_LOSS_POINTS);
        for i in 0..MAX_LOSS_POINTS {
            let idx = (i * (total - 1)) / (MAX_LOSS_POINTS - 1);
            decimated.push(points[idx].clone());
        }
        points = decimated;
    }
    points
}

/// The worker's loss/step SERIES for the learning-progress graph — read fresh
/// from the job tree on each status reply, never stored in the vault record
/// (the record keeps its one-point `loss_tail` honesty invariant; trees of
/// completed runs stay as evidence, so their series stays fetchable, while a
/// rejected run's deleted tree simply yields the record's `loss_tail` alone).
pub fn read_loss_series(job_dir: &std::path::Path) -> Vec<serde_json::Value> {
    read_progress_points(job_dir, "loss")
}

/// Track B-3: the held-out validation series the WORKER measured
/// periodically (val_loss over eval_holdout.jsonl rows — loss the trainer
/// never trained on). Pure read; empty when the run has no val evidence.
pub fn read_val_series(job_dir: &std::path::Path) -> Vec<f64> {
    read_progress_points(job_dir, "val_loss")
        .iter()
        .filter_map(|p| p.get("val_loss").and_then(|v| v.as_f64()))
        .collect()
}

/// A4 overfit-tripwire measurement over a job tree's loss series. None =
/// no loss evidence exists (a pre-training failure), so nothing is claimed.
/// Used at the verdict AND on every failed/cancelled terminal record, so a
/// run whose training diverged (and then died at conversion or eval) still
/// records the memorization signature instead of going silently absent.
fn measure_overfit_tripwire(
    job_dir: &std::path::Path,
) -> Option<crate::training_tripwire::TripwireVerdict> {
    let values: Vec<f64> = read_loss_series(job_dir)
        .iter()
        .filter_map(|p| p.get("loss").and_then(|v| v.as_f64()))
        .collect();
    if values.is_empty() {
        return None;
    }
    let heldout = read_val_series(job_dir);
    Some(crate::training_tripwire::overfit_tripwire_measured(
        &values, &heldout,
    ))
}

fn clear_matching_live_job(job_id: &str) {
    let mut slot = live_slot().lock().unwrap();
    if slot.as_ref().is_some_and(|j| j.job_id == job_id) {
        slot.take();
    }
}

// A locked vault can leave the durable job in 'evaluating' despite a
// rejection. Persist a negative-only marker before attempting terminal
// writes. Its presence can only deny, never authorize, promotion.
fn disqualify(dir: &std::path::Path) -> Result<(), String> {
    let path = dir.join("promotion.denied");
    crate::local_install::checked_path(&path)?;
    match std::fs::File::create_new(path) {
        Ok(f) => f.sync_all().map_err(|e| e.to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("cannot persist promotion refusal: {e}")),
    }
}

fn ensure_not_disqualified(dir: &std::path::Path) -> Result<(), String> {
    let path = dir.join("promotion.denied");
    crate::local_install::checked_path(&path)?;
    if path.try_exists().map_err(|e| e.to_string())? {
        return Err("prior failure or rejection blocks this candidate".into());
    }
    Ok(())
}

fn finish_failed(
    vault: &VaultArc,
    vault_root: &std::path::Path,
    job_id: &str,
    reason: String,
) -> Result<JobPollOutcome, String> {
    // The vault may have locked while the detached pipeline was running.
    // Staged plaintext must not depend on a successful ledger read or write.
    let job_dir = training_jobs_root(&vault_root.display().to_string()).join(job_id);
    let mut warnings = Vec::new();
    if let Err(e) = disqualify(&job_dir) {
        warnings.push(e);
    }
    for file in ["dataset.jsonl", "eval_holdout.jsonl"] {
        if let Err(e) = crate::local_install::checked_path(&job_dir.join(file)) {
            warnings.push(e);
            continue;
        }
        if let Err(e) = std::fs::remove_file(job_dir.join(file)) {
            if e.kind() != std::io::ErrorKind::NotFound {
                warnings.push(format!(
                    "cleanup warning: staged {file} could not be removed: {e}"
                ));
            }
        }
    }
    let outcome = with_vault(vault, |vault| {
        let Some(mut record) = load_one_job(vault, vault_root, job_id) else {
            // The record never persisted: clean the scratch tree, honest error.
            let _ = std::fs::remove_dir_all(
                training_jobs_root(&vault_root.display().to_string()).join(job_id),
            );
            return Err(reason);
        };
        if !record.is_terminal() {
            record.status = JOB_STATUS_FAILED.to_string();
            record.finished_at = Some(now_iso());
            record.push_note(format!("failed: {}", reason));
            // Post-training failures carry the trainer's remaining honesty:
            // the loss tail + the A4 tripwire measured over the real series
            // (a diverged run that died at conversion or eval still records
            // its memorization signature — never a silently absent series).
            let job_dir =
                training_jobs_root(&vault_root.display().to_string()).join(&record.job_id);
            if record.overfit_tripwire.is_none() {
                if let Some(t) = measure_overfit_tripwire(&job_dir) {
                    record.loss_tail = read_loss_tail(&job_dir);
                    record.overfit_tripwire =
                        Some(serde_json::to_value(&t).unwrap_or(serde_json::Value::Null));
                    record.push_note(format!(
                        "failed with training evidence — overfit_tripwire: {}",
                        t.note
                    ));
                }
            }
            copy_log_tails(vault_root, &mut record);
            for warning in warnings {
                record.push_note(warning);
            }
            save_job_record_to_vault(vault, vault_root, &record)?;
        }
        Ok((record.status.clone(), record.stage_notes.clone()))
    });
    // A REGISTERED run's scratch tree is evidence, not garbage: done.json
    // carries the trainer's provenance, peft/ + adapter artifacts are the
    // deterministic convert's products, and the logs back the notes. Live-
    // caught 2026-11-10: the old unconditional clean_job_scratch here erased
    // a fully-trained run's tree the moment its EVAL failed a health check —
    // twice (jobs ljb-5c1…, ljb-0145…). Only a record-less phantom scratch
    // is cleaned now (above).
    clear_matching_live_job(job_id);
    match outcome {
        Ok((status, notes)) => Ok(JobPollOutcome {
            status_changed: true,
            job_id: job_id.to_string(),
            new_status: status,
            notes,
            loss_tail: None,
        }),
        Err(e) => Err(e),
    }
}

fn finish_cancelled(
    vault: &VaultArc,
    vault_root: &std::path::Path,
    job_id: &str,
) -> Result<JobPollOutcome, String> {
    let outcome = with_vault(vault, |vault| {
        let Some(mut record) = load_one_job(vault, vault_root, job_id) else {
            let _ = std::fs::remove_dir_all(
                training_jobs_root(&vault_root.display().to_string()).join(job_id),
            );
            return Ok((
                false,
                String::new(),
                vec!["no job record found for the cancelled child".to_string()],
            ));
        };
        if !record.is_terminal() {
            record.status = JOB_STATUS_CANCELLED.to_string();
            record.finished_at = Some(now_iso());
            record.push_note(
                "cancelled: the trainer child was terminated; nothing registered".into(),
            );
            // Same post-training evidence honesty as finish_failed: a run
            // cancelled mid- or post-training still records its series tail
            // and tripwire before the scratch is cleaned.
            let job_dir =
                training_jobs_root(&vault_root.display().to_string()).join(&record.job_id);
            if record.overfit_tripwire.is_none() {
                if let Some(t) = measure_overfit_tripwire(&job_dir) {
                    record.loss_tail = read_loss_tail(&job_dir);
                    record.overfit_tripwire =
                        Some(serde_json::to_value(&t).unwrap_or(serde_json::Value::Null));
                    record.push_note(format!(
                        "cancelled with training evidence — overfit_tripwire: {}",
                        t.note
                    ));
                }
            }
            copy_log_tails(vault_root, &mut record);
            save_job_record_to_vault(vault, vault_root, &record)?;
        }
        Ok::<(bool, String, Vec<String>), String>((
            true,
            record.status.clone(),
            record.stage_notes.clone(),
        ))
    });
    clean_job_scratch(vault_root, job_id);
    clear_matching_live_job(job_id);
    match outcome {
        Ok((changed, status, notes)) => Ok(JobPollOutcome {
            status_changed: changed,
            job_id: job_id.to_string(),
            new_status: status,
            notes,
            loss_tail: None,
        }),
        Err(e) => Err(e),
    }
}

fn load_one_job(
    vault: &Vault,
    vault_root: &std::path::Path,
    job_id: &str,
) -> Option<TrainingJobRecord> {
    load_job_records_from_vault(vault_root, vault)
        .into_iter()
        .find(|j| j.job_id == job_id)
}

/// Preserve the last log evidence in the vault record (bounded), then the
/// tree can be cleaned without losing why the job ended.
fn copy_log_tails(vault_root: &std::path::Path, record: &mut TrainingJobRecord) {
    let job_dir = training_jobs_root(&vault_root.display().to_string()).join(&record.job_id);
    for name in ["job.err.log", "job.log"] {
        if let Ok(content) = std::fs::read_to_string(job_dir.join(name)) {
            let tail: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
            let mut last8: Vec<&str> = tail.iter().rev().take(8).cloned().collect();
            last8.reverse();
            let joined = last8.join(" | ");
            if !joined.is_empty() {
                record.push_note(format!("{} tail: {}", name, joined));
            }
        }
    }
}

/// Track B-2/B-3 (2026-11-23): carry the worker's SmartTrain preflight
/// (measured warmup-backward peak) and held-out validation evidence into
/// the vault record as bounded stage notes, from the job tree's done.json.
fn note_smarttrain_evidence(job_dir: &std::path::Path, record: &mut TrainingJobRecord) {
    let Ok(content) = std::fs::read_to_string(job_dir.join("done.json")) else {
        return;
    };
    let Ok(done) = serde_json::from_str::<serde_json::Value>(&content) else {
        return;
    };
    if let Some(pf) = done.get("smarttrain_preflight") {
        let vetoed = !pf
            .get("ok")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if vetoed {
            if let Some(e) = pf.get("error").and_then(serde_json::Value::as_str) {
                record.push_note(format!("smarttrain preflight UNMEASURED: {e}"));
            }
        } else {
            record.push_note(format!("smarttrain preflight (warmup-backward): {pf}"));
        }
    }
    if let Some(val) = done.get("heldout_validation") {
        let measured = val
            .get("measured")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        if measured > 0 {
            record.push_note(format!(
                "held-out validation measured {measured} times on the holdout (never trained on): {val}"
            ));
        }
    }
}

/// Track B-4 (2026-11-23, owner GO): bounded checkpoint-resume. A crashed
/// or process-lost trainer whose job tree holds a checkpoint resumes from
/// the last SAVED step instead of dying — at most TRAINER_MAX_RESUMES
/// attempts, then honest FAIL. The budget lives in the job tree
/// (resume-attempts.txt), so an app restart can never mint a fresh budget.
pub const TRAINER_MAX_RESUMES: u32 = 2;
// A status poll has no activity lease, fresh VRAM ceiling, or verified
// snapshot of staged checkpoint inputs. Preserve evidence and the bounded
// controller, but never let a poll start a new, unadmitted trainer child.
const AUTO_RESUME_QUALIFIED: bool = false;
pub const TRAINER_CHECKPOINT_FILE: &str = "checkpoint.pt";
const RESUME_MARKER_FILE: &str = "resume-attempts.txt";

fn trainer_checkpoint_path(job_dir: &std::path::Path) -> std::path::PathBuf {
    job_dir.join(TRAINER_CHECKPOINT_FILE)
}

fn trainer_resumes_used(job_dir: &std::path::Path) -> u32 {
    std::fs::read_to_string(job_dir.join(RESUME_MARKER_FILE))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

fn trainer_reserve_resume(job_dir: &std::path::Path) -> u32 {
    let next = trainer_resumes_used(job_dir) + 1;
    let _ = std::fs::write(job_dir.join(RESUME_MARKER_FILE), next.to_string());
    next
}

/// Scratch cleanup after a terminal status (the dataset mirrors approved
/// rows in the vault; nothing unique is lost).
fn clean_job_scratch(vault_root: &std::path::Path, job_id: &str) {
    let _ =
        std::fs::remove_dir_all(training_jobs_root(&vault_root.display().to_string()).join(job_id));
}

/// Explicit local inspection only. No status polling (which could recover an
/// orphan), consent store creation, trainer lease, file staging or inference.
#[tauri::command]
pub(crate) async fn learning_compute_preview(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::DesktopVaultState>,
    base_sha256: Option<String>,
) -> Result<serde_json::Value, String> {
    use std::sync::atomic::Ordering::SeqCst;
    use tauri::Manager;
    crate::require_main(&window)?;
    if base_sha256.as_deref().is_some_and(|v| !is_sha256_hex(v)) {
        return Err("Expected a 64-hex base digest from model facts.".into());
    }
    let changed = "Vault unavailable or changed; reopen the preview.";
    let epoch = state.lock_epoch.load(SeqCst);
    let (owner, root) = {
        let _session =
            crate::session_commit::post_run(|| state.is_unlocked_mirror()).ok_or(changed)?;
        (
            state.vault_id.lock().map_err(|_| changed)?.clone(),
            state.vault_root.lock().map_err(|_| changed)?.clone(),
        )
    };
    if owner.is_empty() || !std::path::Path::new(&root).is_absolute() {
        return Err(changed.into());
    }
    tauri::async_runtime::spawn_blocking(move || -> Result<serde_json::Value, String> {
        static BUSY: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _busy = BUSY.try_lock().map_err(|_| "Compute preview busy; retry shortly.")?;
        let state = app.state::<crate::DesktopVaultState>();
        let current = || state.lock_epoch.load(SeqCst) == epoch && state.is_unlocked_mirror()
            && state.vault_id.lock().is_ok_and(|id| *id == owner)
            && state.vault_root.lock().is_ok_and(|path| *path == root);
        let path = std::path::Path::new(&root);
        let (rows, bindings) = {
            let _session = crate::session_commit::post_run(current).ok_or(changed)?;
            let lock = state.vault.lock().map_err(|_| changed)?;
            let vault = lock.as_ref().filter(|_| current()).ok_or(changed)?;
            (crate::learning_dataset::personal_preview_rows(path, vault),
             model_compat::load_adapter_entries_from_vault(path, vault))
        };
        let dataset = crate::learning_dataset::preview_rows(rows);
        let registered = bindings.iter().filter(|b| {
            b.workspace == learning_corrections::WORKSPACE_PERSONAL
                && b.status == model_compat::ADAPTER_STATUS_REGISTERED
                && model_compat::validate_adapter_entry(b).is_ok()
        }).collect::<Vec<_>>();
        let matching = base_sha256.as_deref().map(|digest| registered.iter()
            .filter(|b| model_compat::compat_check(digest, b).is_ok()).count());
        if !current() { return Err(changed.into()); }
        let smartvm = crate::smartvm_tool::inspect_package(path);
        let runtime = match training_runtime::verify_runtime_hot(&root) {
            Ok(r) => serde_json::json!({"hot_verified":true, "entries":r.entries,
                "python_version":r.python_version,"torch_build":r.torch_build}),
            Err(_) => serde_json::json!({"hot_verified":false, "reason":"Signed trainer manifest, interpreter or worker missing or invalid."}),
        };
        let backend = crate::training_backends::backend(crate::training_backends::DEFAULT_BACKEND_ID)
            .ok_or("No registered QLoRA backend")?;
        let _session = crate::session_commit::post_run(current).ok_or(changed)?;
        Ok(serde_json::json!({"preview_only":true,"execution_authorized":false,
            "lab_build":crate::beta_scope::LAB, "dataset":dataset, "smartvm":smartvm,
            "lora":{"registered":registered.len(),"matching_supplied_digest":matching,
                "metadata_only":true,"attach_authorized":false},
            "qlora":{"backend":backend.id,"min_free_vram_gib":backend.min_vram_gib,
                "runtime":runtime,"full_verified":false,"launch_authorized":false}}))
    }).await.map_err(|_| "Compute preview interrupted.".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_training_does_not_qualify_checkpoint_respawn() {
        assert!(crate::beta_scope::LOCAL_TRAINING);
        assert!(!AUTO_RESUME_QUALIFIED);
    }

    #[test]
    fn training_requires_product_availability_and_personal_scope() {
        assert!(require_training_scope(false, "personal").is_err());
        for workspace in ["company", "", "unknown", "Personal"] {
            assert!(require_training_scope(true, workspace).is_err());
        }
        assert!(require_training_scope(true, "personal").is_ok());
        assert!(require_training_scope(crate::beta_scope::LOCAL_TRAINING, "personal").is_ok());
    }

    #[test]
    fn pinned_base_digest_must_match_and_missing_artifacts_refuse() {
        let root = std::env::temp_dir().join(format!(
            "unoone-base-integrity-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("create isolated test directory");
        let base = root.join("base.gguf");
        std::fs::write(&base, b"pinned base artifact").expect("write test artifact");
        let pinned = sha256_file(&base).expect("hash test artifact");
        verify_pinned_base_artifact(&base, &pinned).expect("unchanged base is accepted");

        std::fs::write(&base, b"mutated base artifact").expect("mutate test artifact");
        let changed =
            verify_pinned_base_artifact(&base, &pinned).expect_err("changed base must be refused");
        assert!(changed.contains("pinned base artifact changed"));

        std::fs::remove_file(&base).expect("remove isolated test artifact");
        let missing =
            verify_pinned_base_artifact(&base, &pinned).expect_err("missing base must be refused");
        assert!(missing.contains("could not hash pinned base artifact"));
        std::fs::remove_dir(&root).expect("remove isolated test directory");
    }

    #[test]
    fn installed_training_shape_precheck_matches_small_base_and_refuses_12b() {
        let (Ok(vault_root), Ok(small_model), Ok(large_model)) = (
            std::env::var("UNOONE_TRAINER_TEST_VAULT"),
            std::env::var("UNOONE_TRAINER_TEST_SMALL_GGUF"),
            std::env::var("UNOONE_TRAINER_TEST_LARGE_GGUF"),
        ) else {
            eprintln!("skipped live trainer-shape check: test paths were not configured");
            return;
        };
        let vault_root = std::path::PathBuf::from(vault_root);
        let small_model = std::path::PathBuf::from(small_model);
        let large_model = std::path::PathBuf::from(large_model);
        let started = std::time::Instant::now();
        precheck_training_base_shape(
            &vault_root,
            &small_model,
            &small_model.display().to_string(),
        )
        .expect("installed E2B model matches the signed training base");
        let mismatch = precheck_training_base_shape(
            &vault_root,
            &large_model,
            &large_model.display().to_string(),
        )
        .expect_err("installed 12B model must not attach to the small training leaf");
        assert!(mismatch.contains("embedding_length=3840"), "{mismatch}");
        assert!(mismatch.contains("requires 1536"), "{mismatch}");
        assert!(mismatch.contains("Gemma 4 E2B base"), "{mismatch}");
        println!(
            "signed trainer-compatibility precheck: E2B metadata accepted, 12B refused, elapsed_ms={}",
            started.elapsed().as_millis()
        );
    }

    #[test]
    fn orphan_recovery_matrix_checkpoints_and_resumes() {
        use OrphanAction as A;
        // Terminal statuses never mutate (ledger law).
        assert_eq!(
            orphan_action_with_recovery(&crate::training_job::JOB_STATUS_FAILED, false, true, true),
            A::Terminal
        );
        // Trainer done -> completion resume, regardless of checkpoints.
        assert_eq!(
            orphan_action_with_recovery(
                &crate::training_job::JOB_STATUS_TRAINING,
                true,
                false,
                true
            ),
            A::ResumeCompletion
        );
        // Lost trainer WITHOUT checkpoint -> honest fail (pre-checkpoint loss).
        assert_eq!(
            orphan_action_with_recovery(
                &crate::training_job::JOB_STATUS_TRAINING,
                false,
                false,
                true
            ),
            A::FailTrainerLost
        );
        // Checkpoint present + budget -> bounded resume instead of dying.
        assert_eq!(
            orphan_action_with_recovery(
                &crate::training_job::JOB_STATUS_TRAINING,
                false,
                true,
                true
            ),
            A::ResumeTrainer
        );
        // Checkpoint present but budget exhausted -> honest fail (the
        // bounded budget exists so a crash loop cannot spin forever).
        assert_eq!(
            orphan_action_with_recovery(
                &crate::training_job::JOB_STATUS_TRAINING,
                false,
                true,
                false
            ),
            A::FailTrainerLost
        );
        // Convert/eval stages always resume completion.
        assert_eq!(
            orphan_action_with_recovery(
                &crate::training_job::JOB_STATUS_EVALUATING,
                false,
                false,
                false
            ),
            A::ResumeCompletion
        );
    }

    #[test]
    fn resume_budget_lives_in_the_job_tree() {
        let dir = std::env::temp_dir().join(format!("unoone-b4-budget-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        assert_eq!(trainer_resumes_used(&dir), 0);
        assert_eq!(trainer_reserve_resume(&dir), 1);
        assert_eq!(trainer_reserve_resume(&dir), 2);
        assert_eq!(trainer_resumes_used(&dir), 2);
        assert!(
            trainer_resumes_used(&dir) >= TRAINER_MAX_RESUMES,
            "budget exhausted"
        );
        // The budget survives where the checkpoint does: the job tree itself.
        assert!(dir.join("resume-attempts.txt").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_job_records_read_back_with_the_honest_backend_marker() {
        let mut record = fresh_status(JOB_STATUS_FAILED);
        record.backend_id = crate::training_backends::DEFAULT_BACKEND_ID.into();
        let json = serde_json::to_string(&record).expect("record serializes");
        let without_backend: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        let without_backend = serde_json::to_string(&without_backend).expect("re-serialize");
        // A pre-registry ledger line (no backend_id key) must still parse.
        let stripped = {
            let mut map: serde_json::Map<String, serde_json::Value> =
                serde_json::from_str(&without_backend).expect("object");
            map.remove("backend_id");
            serde_json::to_string(&map).expect("map serializes")
        };
        let back: TrainingJobRecord =
            serde_json::from_str(&stripped).expect("legacy record parses");
        assert_eq!(back.backend_id, "pre-registry");
    }

    fn fresh_status(s: &str) -> TrainingJobRecord {
        TrainingJobRecord {
            kind: TRAINING_JOB_KIND.into(),
            schema: TRAINING_JOB_SCHEMA,
            job_id: "ljb-0123456789abcdef".into(),
            dataset_id: "lds-0123456789abcdef".into(),
            base_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            base_artifact_path: "C:\\x\\model.gguf".into(),
            workspace: learning_corrections::WORKSPACE_PERSONAL.into(),
            status: s.into(),
            consented_at: "2026-11-08T00:00:00Z".into(),
            admission: serde_json::json!({}),
            dataset_admission: None,
            overfit_tripwire: None,
            serving_template: None,
            backend_id: crate::training_backends::DEFAULT_BACKEND_ID.into(),
            stage_notes: vec![],
            evaluation_input_sha256: None,
            adapter_sha256: None,
            adapter_path: None,
            adapter_gguf_sha256: None,
            eval_verdict: None,
            loss_tail: None,
            created_at: "2026-11-08T00:00:00Z".into(),
            updated_at: "2026-11-08T00:00:00Z".into(),
            finished_at: None,
        }
    }

    #[test]
    fn job_validation_shape() {
        let j = fresh_status(JOB_STATUS_QUEUED);
        validate_job(&j).expect("queued valid");
        let mut j = fresh_status(JOB_STATUS_COMPLETED);
        validate_job(&j).expect_err("completed without adapter digest");
        j.adapter_sha256 = Some("0".repeat(64));
        validate_job(&j).expect_err("completed without eval verdict");
        for verdict in [
            serde_json::json!({"verdict": "pass"}),
            serde_json::json!({"verdict_pass":false}),
        ] {
            j.eval_verdict = Some(verdict);
            validate_job(&j).expect_err("completed without explicit pass");
        }
        j.eval_verdict = Some(serde_json::json!({"verdict_pass": true}));
        validate_job(&j).expect("completed with both");
        let j = fresh_status("bogus");
        validate_job(&j).expect_err("unknown status");
        let mut j = fresh_status(JOB_STATUS_REJECTED);
        validate_job(&j).expect_err("rejected without verdict");
        j.eval_verdict = Some(serde_json::json!({"verdict_pass": true}));
        validate_job(&j).expect_err("rejected cannot claim PASS");
        j.eval_verdict = Some(serde_json::json!({"verdict_pass": false}));
        validate_job(&j).expect("rejected carries its verdict");
        for stage in [JOB_STATUS_REJECTED, JOB_STATUS_CANCELLED, JOB_STATUS_FAILED] {
            j.status = stage.into();
            j.adapter_path = Some("rejected.gguf".into());
            validate_job(&j).expect_err("no registered adapter on a failed run");
        }
    }

    #[test]
    fn loss_series_reads_the_real_tree() {
        let dir = tempfile::tempdir().expect("temp");
        let job_dir = dir.path().join("ljb-series000000000a");
        std::fs::create_dir_all(&job_dir).expect("job dir");
        // No tree / no file: empty series (rejected runs' deleted trees land here).
        assert!(read_loss_series(dir.path()).is_empty());
        // Non-loss lines (start/error markers) are excluded; loss points kept in order.
        std::fs::write(
            job_dir.join("progress.jsonl"),
            "{\"event\":\"start\"}\n\
             {\"event\":\"step\",\"step\":0,\"total\":100,\"loss\":9.5}\n\
             {\"event\":\"error\"}\n\
             {\"event\":\"step\",\"step\":50,\"total\":100,\"loss\":3.25}\n\
             {\"event\":\"step\",\"step\":100,\"total\":100,\"loss\":1.75}\n",
        )
        .expect("write progress");
        let series = read_loss_series(&job_dir);
        assert_eq!(series.len(), 3, "only loss-bearing lines become points");
        assert_eq!(series[0]["step"], 0);
        assert_eq!(series[1]["loss"], 3.25);
        assert_eq!(series[2]["step"], 100);
    }

    /// A5 parity ledger (2026-11-12, QLoRA research memo): the trainer's
    /// world must be provably the vault's world. The staged dataset.jsonl is
    /// the ONLY input the worker reads, so every row's content must be
    /// byte-identical to the vault row its digest was computed over, and the
    /// A2 prompt (a correction's original text) must survive the stage round
    /// trip exactly as the vault holds it — mask parity starts at staging.
    #[test]
    fn a5_parity_ledger_staged_dataset_rows_match_vault_rows() {
        let train_rows: Vec<crate::learning_dataset::DatasetRow> = (0..6)
            .map(|i| {
                let text = format!(
                    "approved learning content for parity row {} — émojis ✓ and unicode 2026",
                    i
                );
                crate::learning_dataset::DatasetRow {
                    kind: "correction_example".into(),
                    content: text.clone(),
                    content_sha256: crate::learning_dataset::sha256_hex(&text),
                    group: "train-main".into(),
                    origin_ref: format!("correction-{}", i),
                    char_count: text.chars().count(),
                    token_count: None,
                    receipt_at: None,
                    // A2: even rows carry their original side as the prompt.
                    prompt: if i % 2 == 0 {
                        Some(format!("original side of correction {}", i))
                    } else {
                        None
                    },
                }
            })
            .collect();
        let eval_row = crate::learning_dataset::DatasetRow {
            kind: "correction_example".into(),
            content: "held-out row that never trains".into(),
            content_sha256: crate::learning_dataset::sha256_hex("held-out row that never trains"),
            group: "eval-holdout".into(),
            origin_ref: "holdout".into(),
            char_count: "held-out row that never trains".chars().count(),
            token_count: None,
            receipt_at: None,
            prompt: None,
        };
        let dir = tempfile::tempdir().expect("temp");
        stage_dataset_files(dir.path(), &train_rows, &[eval_row]).expect("stage");

        let staged =
            std::fs::read_to_string(dir.path().join("dataset.jsonl")).expect("staged train file");
        let lines: Vec<String> = staged
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(String::from)
            .collect();
        assert_eq!(lines.len(), 6, "every vault row stages exactly once");
        for (i, line) in lines.iter().enumerate() {
            let row: serde_json::Value =
                serde_json::from_str(line).expect("each staged line is one JSON row");
            let content = row["content"].as_str().expect("content field");
            assert_eq!(
                content, train_rows[i].content,
                "row {} content is byte-identical to the vault row",
                i
            );
            let digest = crate::learning_dataset::sha256_hex(content);
            assert_eq!(
                digest, train_rows[i].content_sha256,
                "row {} digest parity holds",
                i
            );
            let prompt = row["prompt"].as_str();
            match &train_rows[i].prompt {
                Some(expected) => assert_eq!(
                    prompt,
                    Some(expected.as_str()),
                    "row {} A2 prompt round-trips",
                    i
                ),
                None => assert!(prompt.is_none(), "row {} carries no prompt side", i),
            }
        }
        // The holdout file exists for the evidence tree and its rows are the
        // eval partition, never the trainer's input.
        let holdout =
            std::fs::read_to_string(dir.path().join("eval_holdout.jsonl")).expect("staged holdout");
        assert_eq!(holdout.lines().filter(|l| !l.trim().is_empty()).count(), 1);
        assert!(
            std::fs::read_to_string(dir.path().join("dataset.jsonl"))
                .expect("staged train file")
                .find("held-out row that never trains")
                .is_none(),
            "the holdout row never leaks into the trainer's input"
        );
    }

    /// A4: the failed/cancelled-evidence lens. A tree with a flat low-loss
    /// series yields the MemorizationRisk verdict (a diverged run that died
    /// at conversion or eval is never silent); a tree without training
    /// evidence yields None (a pre-training failure claims nothing).
    #[test]
    fn a4_failed_run_evidence_lens_measures_the_real_tree() {
        let dir = tempfile::tempdir().expect("temp");
        // No evidence at all → nothing is claimed.
        assert!(measure_overfit_tripwire(dir.path()).is_none());
        // Progress with loss lines that never exist → still None (only
        // loss-bearing points count as evidence; non-finite ones drop).
        std::fs::write(
            dir.path().join("progress.jsonl"),
            "{\"event\":\"start\"}\n{\"event\":\"error\"}\n",
        )
        .expect("write progress");
        assert!(measure_overfit_tripwire(dir.path()).is_none());
        // A real flat-low series → MemorizationRisk, verbatim honesty note.
        let mut lines: Vec<String> = (0..20)
            .map(|i| {
                let loss = if i < 10 { 0.9 - 0.06 * i as f64 } else { 0.10 };
                format!(
                    "{{\"event\":\"step\",\"step\":{},\"loss\":{:.4}}}",
                    i * 2,
                    loss
                )
            })
            .collect();
        lines.push("{\"event\":\"step\",\"step\":40,\"loss\":NaN}".into()); // non-finite stream point is dropped, not treated as evidence
        std::fs::write(dir.path().join("progress.jsonl"), lines.join("\n"))
            .expect("write progress");
        // NOTE: "NaN" is not strict JSON, so serde drops that line — which is
        // exactly the documented worker contract: non-finite losses are
        // elided, and the tripwire measures the last FINITE value.
        let t = measure_overfit_tripwire(dir.path()).expect("evidence exists");
        assert!(matches!(
            t.status,
            crate::training_tripwire::TripwireStatus::MemorizationRisk
        ));
        assert!(t.note.contains("holdout never enters the trainer"));
    }

    #[test]
    fn loss_series_decimates_bounded() {
        let dir = tempfile::tempdir().expect("temp");
        let job_dir = dir.path().join("ljb-series000000000b");
        std::fs::create_dir_all(&job_dir).expect("job dir");
        let body: String = (0..900)
            .map(|s| {
                format!(
                    "{{\"event\":\"step\",\"step\":{s},\"total\":900,\"loss\":{}}}\n",
                    10.0 - s as f64 / 100.0
                )
            })
            .collect();
        std::fs::write(job_dir.join("progress.jsonl"), body).expect("write progress");
        let series = read_loss_series(&job_dir);
        assert_eq!(
            series.len(),
            MAX_LOSS_POINTS,
            "decimated to the bounded ceiling"
        );
        // First and last points always survive the decimation.
        assert_eq!(series[0]["step"], 0);
        assert_eq!(series[MAX_LOSS_POINTS - 1]["step"], 899);
        // Monotonic non-decreasing step order preserved.
        let steps: Vec<i64> = series
            .iter()
            .map(|p| p["step"].as_i64().expect("int step"))
            .collect();
        for w in steps.windows(2) {
            assert!(w[0] <= w[1], "steps stay ordered");
        }
        // Malformed lines are skipped, never fatal.
        std::fs::write(
            job_dir.join("progress.jsonl"),
            "not-json\n{\"event\":\"step\",\"step\":1,\"total\":2,\"loss\":2.0}\n",
        )
        .expect("write progress");
        let series = read_loss_series(&job_dir);
        assert_eq!(series.len(), 1, "a bad line is skipped");
    }

    #[test]
    fn unresolved_trainer_defers_even_without_recent_progress() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for stage in [JOB_STATUS_QUEUED, JOB_STATUS_PREPARING, JOB_STATUS_TRAINING] {
            let jobs = [fresh_status(stage)];
            let dir = training_jobs_root(&root.display().to_string()).join(&jobs[0].job_id);
            std::fs::create_dir_all(&dir).unwrap();
            assert!(unresolved_trainer(root, &jobs));
            let progress = std::fs::File::create(dir.join("progress.jsonl")).unwrap();
            assert!(unresolved_trainer(root, &jobs));
            progress
                .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
                .unwrap();
            drop(progress);
            std::fs::write(dir.join("checkpoint.pt"), "checkpoint").unwrap();
            assert!(unresolved_trainer(root, &jobs));
            std::fs::write(dir.join("done.json"), "{").unwrap();
            assert!(unresolved_trainer(root, &jobs));
            for bad in [
                "{}",
                r#"{"job_id":"other","ok":true}"#,
                r#"{"job_id":"ljb-0123456789abcdef","ok":true,"status":"failed"}"#,
            ] {
                std::fs::write(dir.join("done.json"), bad).unwrap();
                assert!(unresolved_trainer(root, &jobs));
            }
            std::fs::write(
                dir.join("done.json"),
                r#"{"job_id":"ljb-0123456789abcdef","ok":true}"#,
            )
            .unwrap();
            assert!(!unresolved_trainer(root, &jobs));
            std::fs::remove_dir_all(dir).unwrap();
        }
        for stage in [
            JOB_STATUS_CONVERTING,
            JOB_STATUS_EVALUATING,
            JOB_STATUS_FAILED,
        ] {
            assert!(!unresolved_trainer(root, &[fresh_status(stage)]));
        }
    }

    #[test]
    fn negative_evidence_survives_vault_failure_and_is_per_job() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        ensure_not_disqualified(dir.path()).unwrap();
        disqualify(dir.path()).unwrap();
        disqualify(dir.path()).unwrap();
        assert!(ensure_not_disqualified(dir.path()).is_err());
        ensure_not_disqualified(other.path()).unwrap();
    }

    #[test]
    fn publication_is_exclusive_and_uncommitted_files_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("candidate");
        let dst = tmp.path().join("published");
        std::fs::write(&src, b"").unwrap();
        assert!(PendingAdapter::copy(&src, &dst).is_err());
        assert!(!dst.exists());
        std::fs::write(&src, b"fixture").unwrap();
        drop(PendingAdapter::copy(&src, &dst).unwrap());
        assert!(!dst.exists());
        let mut ok = PendingAdapter::copy(&src, &dst).unwrap();
        ok.committed = true;
        drop(ok);
        std::fs::write(&src, b"other").unwrap();
        assert!(PendingAdapter::copy(&src, &dst).is_err());
        assert_eq!(std::fs::read(&dst).unwrap(), b"fixture");
    }

    #[test]
    fn removed_dataset_blocks_completion_before_ledger_advance() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        Vault::create(&root, b"training-job-test").unwrap();
        let mut v = Vault::open(&root).unwrap();
        v.unlock(b"training-job-test").unwrap();
        let mut job = fresh_status(JOB_STATUS_TRAINING);
        job.dataset_admission = Some(serde_json::json!({"snapshot_sha256": "a".repeat(64)}));
        save_job_record_to_vault(&mut v, &root, &job).unwrap();
        let vault: VaultArc = std::sync::Arc::new(std::sync::Mutex::new(Some(v)));
        for stage in [JOB_STATUS_CONVERTING, JOB_STATUS_EVALUATING] {
            job.status = stage.into();
            let err = enter_completion_stage(&vault, &root, &job).unwrap_err();
            assert!(err.contains("Dataset no longer registered"));
            let current = with_vault(&vault, |v| Ok(load_one_job(v, &root, &job.job_id)))
                .unwrap()
                .unwrap();
            assert_eq!(current.status, JOB_STATUS_TRAINING);
        }
    }

    #[test]
    fn completion_requires_exact_frozen_snapshot_even_on_reentry() {
        let digest = "a".repeat(64);
        for stage in [JOB_STATUS_CONVERTING, JOB_STATUS_EVALUATING] {
            let mut job = fresh_status(stage);
            assert!(verify_frozen_snapshot(&job, None).is_err());
            job.dataset_admission = Some(serde_json::json!({"snapshot_sha256":"invalid"}));
            assert!(verify_frozen_snapshot(&job, Some("invalid")).is_err());
            job.dataset_admission = Some(serde_json::json!({"snapshot_sha256": &digest}));
            assert!(verify_frozen_snapshot(&job, None).is_err());
            assert!(verify_frozen_snapshot(&job, Some(&"b".repeat(64))).is_err());
            verify_frozen_snapshot(&job, Some(&digest)).unwrap();
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn unsupported_lease_refuses_without_creating_scratch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("unopened");
        assert!(trainer_lease(&root).is_err());
        assert!(!root.exists());
    }

    #[cfg(windows)]
    #[test]
    fn trainer_lease_excludes_until_last_duplicate_closes() {
        let tmp = tempfile::tempdir().unwrap();
        let lease = trainer_lease(tmp.path()).unwrap();
        let worker = lease.try_clone().unwrap();
        drop(lease);
        assert!(trainer_lease(tmp.path()).is_err());
        drop(worker);
        assert!(trainer_lease(tmp.path()).is_ok());
    }

    // Cure #9 (live-caught 2026-11-10): the model loader defers to a live
    // training run OR a completion pipeline in flight. The helper sits in
    // llama.rs; this test feeds it REAL machine state through the actual
    // slots the runtime uses, not mocks of the helper itself.
    #[test]
    fn training_live_state_defers_the_model_loader() {
        let _guard = SLOT_TEST.lock().unwrap();
        // No live training and no completion pipeline: the loader may run.
        assert_eq!(crate::llama::training_defer_reason(), None);
        // A live job (synthesized with the real LiveJob shape, no child)
        // defers it — this is exactly what run #6's eval needed: no loader
        // competing for the 8 GB VRAM mid-run.
        *live_slot().lock().unwrap() = Some(LiveJob {
            job_id: "ljb-defer-test000000".to_string(),
            cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            started_at: "2026-11-10T00:00:00Z".to_string(),
            child: None,
            _lease: tempfile::tempfile().unwrap(),
        });
        assert!(set_cancel_requested().is_err());
        let reason = crate::llama::training_defer_reason();
        assert!(reason.is_some(), "a live job must defer the loader");
        assert!(crate::training_job::any_training_live());
        *live_slot().lock().unwrap() = None;
        // A completion-pipeline entry (the convert→eval window, when no live
        // job remains) defers it too — run #5's auto-load landed mid-eval.
        {
            let mut done = completion_in_flight_slot().lock().unwrap();
            done.insert("ljb-defer-test000000".to_string());
        }
        let reason = crate::llama::training_defer_reason();
        assert!(
            reason.is_some(),
            "a completion in flight must defer the loader"
        );
        completion_in_flight_slot()
            .lock()
            .unwrap()
            .remove("ljb-defer-test000000");
        assert_eq!(crate::llama::training_defer_reason(), None);
    }

    #[test]
    fn terminal_jobs_and_status_words() {
        assert!(fresh_status(JOB_STATUS_COMPLETED).is_terminal());
        assert!(fresh_status(JOB_STATUS_REJECTED).is_terminal());
        assert!(fresh_status(JOB_STATUS_FAILED).is_terminal());
        assert!(fresh_status(JOB_STATUS_CANCELLED).is_terminal());
        assert!(!fresh_status(JOB_STATUS_TRAINING).is_terminal());
        assert_eq!(statuses().len(), 9);
    }

    #[test]
    fn note_bound_is_fair() {
        let mut j = fresh_status(JOB_STATUS_QUEUED);
        for i in 0..(MAX_STAGE_NOTES + 10) {
            j.push_note(format!("note-{}", i));
        }
        assert_eq!(j.stage_notes.len(), MAX_STAGE_NOTES);
        assert_eq!(
            j.stage_notes.last().unwrap(),
            &format!("note-{}", MAX_STAGE_NOTES + 9)
        );
        // Long notes are trimmed, never clipped mid-semantic.
        j.push_note("x".repeat(400));
        assert!(j.stage_notes.last().unwrap().chars().count() <= 301);
    }

    #[test]
    fn transitions_forward_or_terminal() {
        for stage in [
            JOB_STATUS_QUEUED,
            JOB_STATUS_PREPARING,
            JOB_STATUS_TRAINING,
            JOB_STATUS_CONVERTING,
        ] {
            assert!(!status_transition_allowed(stage, JOB_STATUS_COMPLETED));
        }
        assert!(status_transition_allowed(
            JOB_STATUS_EVALUATING,
            JOB_STATUS_COMPLETED
        ));
        assert!(status_transition_allowed(
            JOB_STATUS_QUEUED,
            JOB_STATUS_PREPARING
        ));
        assert!(status_transition_allowed(
            JOB_STATUS_PREPARING,
            JOB_STATUS_TRAINING
        ));
        assert!(status_transition_allowed(
            JOB_STATUS_EVALUATING,
            JOB_STATUS_REJECTED
        ));
        assert!(status_transition_allowed(
            JOB_STATUS_TRAINING,
            JOB_STATUS_CANCELLED
        ));
        assert!(!status_transition_allowed(
            JOB_STATUS_COMPLETED,
            JOB_STATUS_TRAINING
        ));
        assert!(!status_transition_allowed(
            JOB_STATUS_CANCELLED,
            JOB_STATUS_TRAINING
        ));
        assert!(!status_transition_allowed(
            JOB_STATUS_QUEUED,
            JOB_STATUS_COMPLETED
        ));
    }

    #[test]
    fn orphan_actions_cover_every_status() {
        for s in statuses() {
            let action = orphan_action(s);
            if is_terminal_status(s) {
                assert_eq!(action, OrphanAction::Terminal, "{} never mutates", s);
            } else {
                assert_ne!(
                    action,
                    OrphanAction::Terminal,
                    "{} is recoverable or honestly failed",
                    s
                );
            }
        }
        assert_eq!(
            orphan_action(JOB_STATUS_TRAINING),
            OrphanAction::FailTrainerLost
        );
        assert_eq!(
            orphan_action(JOB_STATUS_QUEUED),
            OrphanAction::FailTrainerLost
        );
        assert_eq!(
            orphan_action(JOB_STATUS_PREPARING),
            OrphanAction::FailTrainerLost
        );
        assert_eq!(
            orphan_action(JOB_STATUS_CONVERTING),
            OrphanAction::ResumeCompletion
        );
        assert_eq!(
            orphan_action(JOB_STATUS_EVALUATING),
            OrphanAction::ResumeCompletion
        );
    }

    fn is_terminal_status(s: &str) -> bool {
        matches!(
            s,
            JOB_STATUS_REJECTED | JOB_STATUS_COMPLETED | JOB_STATUS_FAILED | JOB_STATUS_CANCELLED
        )
    }

    #[test]
    fn trainer_stage_with_done_json_never_burns_a_finished_run() {
        // The 2026-11-10 live catch: a fully-trained run (done.json + peft on
        // disk) whose record never advanced past the trainer stages because
        // the app wedged and died — the resume lane must re-enter the
        // completion pipeline, not fail a provably-finished run.
        for s in [JOB_STATUS_QUEUED, JOB_STATUS_PREPARING, JOB_STATUS_TRAINING] {
            assert_eq!(
                orphan_action_with_artifacts(s, true),
                OrphanAction::ResumeCompletion,
                "{} with done.json resumes",
                s
            );
            assert_eq!(
                orphan_action_with_artifacts(s, false),
                OrphanAction::FailTrainerLost,
                "{} without done.json is honestly lost",
                s
            );
        }
        // Convert/eval stages already re-run regardless of artifacts: the
        // presence flag must not regress them to FailTrainerLost.
        for s in [JOB_STATUS_CONVERTING, JOB_STATUS_EVALUATING] {
            assert_eq!(
                orphan_action_with_artifacts(s, false),
                OrphanAction::ResumeCompletion
            );
            assert_eq!(
                orphan_action_with_artifacts(s, true),
                OrphanAction::ResumeCompletion
            );
        }
        // Terminal records never mutate under either answer.
        for s in statuses().iter().filter(|s| is_terminal_status(s)) {
            assert_eq!(
                orphan_action_with_artifacts(s, true),
                OrphanAction::Terminal
            );
        }
    }

    static SLOT_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[test]
    fn concurrent_orphan_claims_have_one_winner_until_cleanup() {
        let _guard = SLOT_TEST.lock().unwrap();
        let barrier = std::sync::Barrier::new(16);
        let winners = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..16)
                .map(|i| {
                    let gate = &barrier;
                    scope.spawn(move || {
                        let id = format!("synthetic-{i}");
                        gate.wait();
                        mark_completion_in_flight(&id).then_some(id)
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(winners.len(), 1);
        completion_finished("wrong-owner");
        assert!(!mark_completion_in_flight("late"));
        completion_finished(&winners[0]);
        assert!(!any_completion_in_flight());
    }

    #[test]
    fn completion_in_flight_never_stacks_a_second_pipeline() {
        let _guard = SLOT_TEST.lock().unwrap();
        assert!(mark_completion_in_flight("test-job-stack"));
        // A second mark for the same job is refused.
        assert!(!mark_completion_in_flight("test-job-stack"));
        assert!(!mark_completion_in_flight("test-job-stack"));
        // Even a different orphan must wait.
        assert!(!mark_completion_in_flight("test-job-other"));
        completion_finished("test-job-stack");
        assert!(mark_completion_in_flight("test-job-stack"));
        completion_finished("test-job-stack");
        completion_finished("test-job-other");
    }

    #[test]
    fn vault_roundtrip_tombstone_then_write() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path().join("UNOONE");
        unoone_vault_core::Vault::create(&root, b"training-job-test").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&root).expect("open");
        vault.unlock(b"training-job-test").expect("unlock");
        let a = fresh_status(JOB_STATUS_QUEUED);
        crate::training_job::save_job_record_to_vault(&mut vault, &root, &a).expect("save");
        // Advance status: old record tombstones, fresh record written.
        let mut b = a.clone();
        b.status = JOB_STATUS_TRAINING.into();
        b.push_note("started".into());
        crate::training_job::save_job_record_to_vault(&mut vault, &root, &b).expect("advance");
        let loaded = crate::training_job::load_job_records_from_vault(&root, &vault);
        assert_eq!(loaded.len(), 1, "exactly one live record survives");
        assert_eq!(loaded[0].status, JOB_STATUS_TRAINING);
        assert_eq!(loaded[0].job_id, a.job_id);
        // A foreign Memory payload is skipped, never invented.
        let rec = Record::new(RecordType::Memory, "DESKTOP", "test-device");
        vault
            .write_record(
                rec,
                &serde_json::to_vec(&serde_json::json!({"unrelated": true})).unwrap(),
            )
            .expect("foreign write");
        assert_eq!(
            crate::training_job::load_job_records_from_vault(&root, &vault).len(),
            1
        );
    }

    #[test]
    fn adapters_root_stays_outside_the_models_tree() {
        let root = "X:\\vault-root";
        let jobs = training_jobs_root(root);
        let adapters = adapters_root(root);
        let lowered = format!("{};{}", jobs.display(), adapters.display()).to_lowercase();
        assert!(!lowered.contains("\\models\\"), "{}", lowered);
        assert!(jobs.ends_with("training-jobs"));
        assert!(adapters.ends_with("adapters"));
    }
}
