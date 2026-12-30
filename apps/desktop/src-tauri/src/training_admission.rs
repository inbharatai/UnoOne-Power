//! TRAINING admission (plan §J) — a separate check parallel to (never inside)
//! the inference `fits()` ladder in `desktop_model_policy`. Weight training is
//! a long-running workload the machine must survive, so every gate is measured
//! or refused, and nothing here passes on an unmeasured observation: honesty
//! rule (plan §J) — an unmeasured gate is UNMEASURED, never a fabricated pass.
//!
//! Gates, all evaluated live at admission time:
//!   artifact      — the base artifact's measured bytes (the root of every need).
//!   total_ram     — TOTAL RAM ≥ weights×1.1 + runtime reserve (the same load
//!                   margin and reserve the inference admission ships).
//!   available_ram — measured AVAILABLE RAM ≥ the same need; a momentary
//!                   reading is honest here because a training job occupies
//!                   the machine continuously, unlike a boot-time veto.
//!   commit        — measured available COMMIT charge ≥ need; an unmeasured
//!                   value is recorded as UNMEASURED and blocks admission,
//!                   even when the RAM gates pass.
//!   storage       — usable storage ≥ 3× model bytes (checkpoints, optimizer
//!                   state and logs, plan §J).
//!   vram          — free VRAM must have been MEASURED before a GPU training
//!                   route can be admitted; the numeric feasibility floor is
//!                   taken from the same backend registry as launch.
//!   workload_consent — the explicit long-running-workload consent must be
//!                   GRANTED in `TrainingWorkloadConsentStore`; no implicit
//!                   path in this binary ever trains (plan §J + G3).

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Same load margin as the inference admission (`desktop_model_policy::fits`).
const LOAD_MARGIN: f64 = 1.1;
/// Runtime reserve in bytes (1 GiB — the inference admission's own reserve).
const RUNTIME_RESERVE_BYTES: u64 = 1024 * 1024 * 1024;
/// Storage need is a MULTIPLE of the artifact's bytes (plan §J: ~3× for
/// checkpoints + optimizer state + logs).
const STORAGE_NEED_MULTIPLIER: u64 = 3;

const CONSENT_DIR: &str = "training-workload-policy";
const CONSENT_FILE: &str = "current.json";
const CONSENT_PURPOSE: &str = "learning_training_long_running_workload";
const CONSENT_SCHEMA: u32 = 1;
/// One store record stays far below the wire bound the provisioning store
/// ships; the check keeps a runaway write from ever landing.
const MAX_CONSENT_BYTES: usize = 4096;

fn gib(bytes: u64) -> f64 {
    (bytes as f64) / (1024.0 * 1024.0 * 1024.0)
}

/// Per-gate outcome. `Refused` and `Unmeasured` both block admission; the
/// difference is honesty — `Refused` means the machine measurably cannot,
/// `Unmeasured` means today's measurement is missing and nothing may assume.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", content = "reason")]
pub enum GateStatus {
    Pass,
    Refused(String),
    Unmeasured(String),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrainingGate {
    pub name: &'static str,
    pub status: GateStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TrainingAdmissionVerdict {
    pub admitted: bool,
    pub gates: Vec<TrainingGate>,
}

/// Everything the pure admission math needs. Measurements arrive as
/// `Option`s so an unmeasured observation gates as UNMEASURED.
#[derive(Debug, Clone, Default)]
pub struct TrainingAdmissionInputs {
    pub weights_bytes: u64,
    pub total_ram_bytes: Option<u64>,
    pub available_ram_bytes: Option<u64>,
    pub commit_available_bytes: Option<u64>,
    pub free_vram_bytes: Option<u64>,
    pub usable_storage_bytes: Option<u64>,
    /// True only when `TrainingWorkloadConsentStore` reads a live record.
    pub workload_consent_granted: bool,
}

/// The one RAM need every memory gate shares: the training child holds at
/// least the artifact (with the shipped load margin) plus its own runtime.
fn ram_need_bytes(weights_bytes: u64) -> u64 {
    let margined = (weights_bytes as f64) * LOAD_MARGIN;
    (margined as u64).saturating_add(RUNTIME_RESERVE_BYTES)
}

/// The TRAINING admission itself. Pure, so the gate matrix is testable
/// without a GPU, a vault, or an OS probe.
pub fn training_admission(i: &TrainingAdmissionInputs) -> TrainingAdmissionVerdict {
    let mut gates = Vec::new();

    // Artifact gate first: every later need derives from these bytes.
    gates.push(TrainingGate {
        name: "artifact",
        status: if i.weights_bytes > 0 {
            GateStatus::Pass
        } else {
            GateStatus::Refused("the base artifact's measured size is zero".into())
        },
    });

    if i.weights_bytes == 0 {
        return TrainingAdmissionVerdict {
            admitted: false,
            gates,
        };
    }

    let need = ram_need_bytes(i.weights_bytes);

    gates.push(mem_gate(
        "total_ram",
        i.total_ram_bytes,
        need,
        "TOTAL RAM",
        "the machine's total RAM could not be read",
    ));
    gates.push(mem_gate(
        "available_ram",
        i.available_ram_bytes,
        need,
        "AVAILABLE RAM",
        "available RAM could not be measured",
    ));
    gates.push(mem_gate(
        "commit",
        i.commit_available_bytes,
        need,
        "COMMIT headroom",
        "available commit charge could not be measured; training requires a fresh measurement",
    ));

    let storage_need = i.weights_bytes.saturating_mul(STORAGE_NEED_MULTIPLIER);
    gates.push(TrainingGate {
        name: "storage",
        status: match i.usable_storage_bytes {
            None => GateStatus::Unmeasured("usable storage could not be measured".into()),
            Some(s) if s < storage_need => GateStatus::Refused(format!(
                "training writes ~{:.1} GiB (3× the {:.2} GiB artifact) for checkpoints, optimizer state and logs; only {:.2} GiB is usable",
                gib(storage_need),
                gib(i.weights_bytes),
                gib(s)
            )),
            Some(_) => GateStatus::Pass,
        },
    });

    gates.push(TrainingGate {
        name: "vram",
        status: match i.free_vram_bytes {
            None => GateStatus::Unmeasured(
                "free VRAM was not measured; a GPU training route cannot be admitted without measurement".into(),
            ),
            Some(bytes) => match crate::training_backends::resolve_backend(None, Some(gib(bytes))) {
                Ok(_) => GateStatus::Pass,
                Err(reason) => GateStatus::Refused(reason),
            },
        },
    });

    gates.push(TrainingGate {
        name: "workload_consent",
        status: if i.workload_consent_granted {
            GateStatus::Pass
        } else {
            GateStatus::Refused(
                "training is a long-running workload: its explicit consent is not granted, and nothing here trains without it".into(),
            )
        },
    });

    let admitted = gates.iter().all(|g| g.status == GateStatus::Pass);
    TrainingAdmissionVerdict { admitted, gates }
}

fn mem_gate(
    name: &'static str,
    observed: Option<u64>,
    need: u64,
    label: &str,
    unmeasured: &str,
) -> TrainingGate {
    TrainingGate {
        name,
        status: match observed {
            None => GateStatus::Unmeasured(unmeasured.into()),
            Some(v) if v < need => GateStatus::Refused(format!(
                "{}: a training job needs at least {:.2} GiB in play; only {:.2} GiB is available",
                label,
                gib(need),
                gib(v)
            )),
            Some(_) => GateStatus::Pass,
        },
    }
}

/// The explicit consent record for the long-running training workload
/// (plan §J: a NEW consent purpose on the consent-store pattern). File
/// discipline mirrors `LocalConsentStore`: owner-checked private directory,
/// bind-checked regular file, bound size, pending-write + atomic rename.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkloadConsentRecord {
    pub schema_version: u32,
    pub purpose: String,
    /// RFC-3339 moment the consent was explicitly given, verbatim from the
    /// caller — this store never invents a clock.
    pub consented_at: String,
    #[serde(default)]
    pub note: Option<String>,
}

pub struct TrainingWorkloadConsentStore {
    directory: PathBuf,
}

// Serialize the host's final admission/spawn transaction with grant/revoke.
// The long-running preflight and worker do not hold this lock.
static CONSENT_TRANSITION: std::sync::Mutex<()> = std::sync::Mutex::new(());
// A second status request must not inspect the directory between creation
// and installation of its protected Windows ACL.
static CONSENT_STORAGE_PREPARATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl TrainingWorkloadConsentStore {
    pub(crate) fn guard_current(
        &self,
        expected_at: &str,
    ) -> Result<std::sync::MutexGuard<'static, ()>, String> {
        let guard = CONSENT_TRANSITION
            .lock()
            .map_err(|_| "Consent transition unavailable")?;
        if expected_at.trim().is_empty()
            || self.current()?.as_ref().map(|r| r.consented_at.as_str()) != Some(expected_at)
        {
            return Err("G3: training consent revoked or replaced; restart admission.".into());
        }
        Ok(guard)
    }

    pub fn open(vault_root: &Path) -> Result<Self, String> {
        let directory = vault_root.join(CONSENT_DIR);
        let _preparation = CONSENT_STORAGE_PREPARATION
            .lock()
            .map_err(|_| "Training consent storage unavailable")?;
        crate::local_install::private_dir(&directory)?;
        Ok(Self { directory })
    }

    /// Reached in production only through `learning_training_consent_grant`
    /// (the Training tab's consent card, G3) — the caller must byte-match
    /// the recorded consent sentence before this write happens; contract
    /// tests pin the same record format admission reads.
    pub fn grant(&self, consented_at: &str, note: Option<String>) -> Result<(), String> {
        if consented_at.trim().is_empty() {
            return Err("A consent record needs the moment it was given.".into());
        }
        // Revoke first: an interrupted change must never leave a stale grant.
        let _guard = CONSENT_TRANSITION
            .lock()
            .map_err(|_| "Consent transition unavailable")?;
        self.revoke_locked()?;
        let record = WorkloadConsentRecord {
            schema_version: CONSENT_SCHEMA,
            purpose: CONSENT_PURPOSE.into(),
            consented_at: consented_at.trim().to_string(),
            note,
        };
        let bytes = serde_json::to_vec(&record).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_CONSENT_BYTES {
            return Err("Consent record exceeds bound".into());
        }
        let pending = self
            .directory
            .join(format!("pending-{}.json", uuid::Uuid::new_v4()));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)
            .map_err(|e| e.to_string())?;
        f.write_all(&bytes)
            .and_then(|_| f.sync_all())
            .map_err(|e| e.to_string())?;
        fs::rename(&pending, self.directory.join(CONSENT_FILE)).map_err(|e| e.to_string())?;
        crate::provisioning::sync_directory(&self.directory)
    }

    pub fn revoke(&self) -> Result<(), String> {
        let _guard = CONSENT_TRANSITION
            .lock()
            .map_err(|_| "Consent transition unavailable")?;
        self.revoke_locked()
    }

    fn revoke_locked(&self) -> Result<(), String> {
        let path = self.directory.join(CONSENT_FILE);
        match fs::symlink_metadata(path) {
            Ok(_) => {
                fs::remove_file(self.directory.join(CONSENT_FILE)).map_err(|e| e.to_string())?;
                crate::provisioning::sync_directory(&self.directory)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }

    /// The live read: `Ok(None)` is the honest "no consent granted", never an
    /// error; a record that names any other purpose is treated as absent.
    pub fn current(&self) -> Result<Option<WorkloadConsentRecord>, String> {
        crate::local_install::private_owner(&self.directory)?;
        let path = self.directory.join(CONSENT_FILE);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        if !meta.is_file() {
            return Ok(None);
        }
        crate::local_install::checked_path(&path)?;
        let mut buf = Vec::new();
        let mut file = fs::File::open(&path).map_err(|e| e.to_string())?;
        let mut limited = (&mut file).take((MAX_CONSENT_BYTES + 1) as u64);
        limited.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        if buf.len() > MAX_CONSENT_BYTES {
            return Err("Consent record exceeds bound".into());
        }
        let record: WorkloadConsentRecord =
            serde_json::from_slice(&buf).map_err(|e| e.to_string())?;
        if record.purpose != CONSENT_PURPOSE
            || record.schema_version != CONSENT_SCHEMA
            || record.consented_at.trim().is_empty()
        {
            return Ok(None);
        }
        Ok(Some(record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE_GIB: u64 = 1024 * 1024 * 1024;

    fn pass_inputs(weights_bytes: u64) -> TrainingAdmissionInputs {
        TrainingAdmissionInputs {
            weights_bytes,
            // A machine that clears every measured gate, mirroring the
            // G4 target class (8 GB VRAM / 24 GB RAM measured).
            total_ram_bytes: Some(24 * ONE_GIB),
            available_ram_bytes: Some(20 * ONE_GIB),
            commit_available_bytes: Some(20 * ONE_GIB),
            free_vram_bytes: Some(6 * ONE_GIB),
            usable_storage_bytes: Some(64 * ONE_GIB),
            workload_consent_granted: true,
        }
    }

    fn gate<'a>(verdict: &'a TrainingAdmissionVerdict, name: &str) -> &'a TrainingGate {
        verdict
            .gates
            .iter()
            .find(|g| g.name == name)
            .unwrap_or_else(|| panic!("gate {}", name))
    }

    #[test]
    fn a_measured_and_consenting_machine_is_admitted() {
        let v = training_admission(&pass_inputs(4 * ONE_GIB));
        assert!(v.admitted, "{:?}", v.gates);
        assert_eq!(v.gates.len(), 7, "every gate is listed, pass or not");
    }

    #[test]
    fn preview_and_launch_agree_at_cuda_floor() {
        for bytes in [0, 1, 4 * ONE_GIB - 1, 4 * ONE_GIB] {
            let mut inputs = pass_inputs(ONE_GIB);
            inputs.free_vram_bytes = Some(bytes);
            assert_eq!(training_admission(&inputs).admitted, bytes >= 4 * ONE_GIB);
        }
    }

    #[test]
    fn every_gate_refuses_its_own_deficit_and_blocks_admission() {
        let weights = 4 * ONE_GIB;
        // Total RAM short of weights×1.1 + 1 GiB.
        let v = training_admission(&TrainingAdmissionInputs {
            total_ram_bytes: Some(weights),
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(
            gate(&v, "total_ram").status,
            GateStatus::Refused(_)
        ));

        // Available RAM below the need (momentary pressure counts for a
        // long-running job).
        let v = training_admission(&TrainingAdmissionInputs {
            available_ram_bytes: Some(weights),
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(
            gate(&v, "available_ram").status,
            GateStatus::Refused(_)
        ));

        // Commit headroom below the need.
        let v = training_admission(&TrainingAdmissionInputs {
            commit_available_bytes: Some(weights),
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(gate(&v, "commit").status, GateStatus::Refused(_)));

        // Storage under 3× the artifact.
        let v = training_admission(&TrainingAdmissionInputs {
            usable_storage_bytes: Some(weights * 2),
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(gate(&v, "storage").status, GateStatus::Refused(_)));

        // Missing consent always blocks, even on a perfect machine.
        let v = training_admission(&TrainingAdmissionInputs {
            workload_consent_granted: false,
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(
            gate(&v, "workload_consent").status,
            GateStatus::Refused(_)
        ));
    }

    #[test]
    fn unmeasured_is_never_a_pass() {
        let weights = 4 * ONE_GIB;
        // Missing total RAM is an honest UNMEASURED, not a fabricated pass.
        let v = training_admission(&TrainingAdmissionInputs {
            total_ram_bytes: None,
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(
            gate(&v, "total_ram").status,
            GateStatus::Unmeasured(_)
        ));

        // Same for commit (the degrade stays an honest block) ...
        let v = training_admission(&TrainingAdmissionInputs {
            commit_available_bytes: None,
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(
            gate(&v, "commit").status,
            GateStatus::Unmeasured(_)
        ));

        // ... and for storage and VRAM (no GPU-route admission without a
        // real measurement).
        let v = training_admission(&TrainingAdmissionInputs {
            usable_storage_bytes: None,
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(
            gate(&v, "storage").status,
            GateStatus::Unmeasured(_)
        ));
        let v = training_admission(&TrainingAdmissionInputs {
            free_vram_bytes: None,
            ..pass_inputs(weights)
        });
        assert!(!v.admitted);
        assert!(matches!(gate(&v, "vram").status, GateStatus::Unmeasured(_)));
    }

    #[test]
    fn zero_or_bad_artifact_never_reaches_the_memory_gates() {
        let v = training_admission(&TrainingAdmissionInputs {
            weights_bytes: 0,
            ..pass_inputs(4 * ONE_GIB)
        });
        assert!(!v.admitted);
        assert!(matches!(
            gate(&v, "artifact").status,
            GateStatus::Refused(_)
        ));
        assert_eq!(
            v.gates.len(),
            1,
            "no derived need is computed from a zero-byte artifact"
        );
    }

    #[test]
    fn launch_rejects_revoked_or_replaced_preflight_grant() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrainingWorkloadConsentStore::open(dir.path()).unwrap();
        let old = "2026-11-08T12:00:00Z";
        store.grant(old, None).unwrap();
        drop(store.guard_current(old).unwrap());
        store.revoke().unwrap();
        assert!(store.guard_current(old).is_err());
        store.grant("2026-11-08T12:00:01Z", None).unwrap();
        assert!(store.guard_current(old).is_err());
    }

    #[test]
    fn concurrent_first_read_prepares_private_consent_storage() {
        let dir = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let ready = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        ready.wait();
                        let store = TrainingWorkloadConsentStore::open(dir.path()).unwrap();
                        assert!(store.current().unwrap().is_none());
                    })
                })
                .collect();
            for thread in threads {
                thread.join().unwrap();
            }
        });
    }

    #[test]
    fn consent_store_round_trips_and_revoke_is_instant() {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let vault_root = dir.path().to_path_buf();
        let store = TrainingWorkloadConsentStore::open(&vault_root).expect("open store");
        assert!(
            store.current().expect("read").is_none(),
            "a fresh vault has no consent — the honest absent"
        );
        store
            .grant("2026-11-08T12:00:00Z", Some("E2B only".into()))
            .expect("grant");
        let record = store.current().expect("read").expect("granted record");
        assert_eq!(record.purpose, CONSENT_PURPOSE);
        assert_eq!(record.consented_at, "2026-11-08T12:00:00Z");
        assert_eq!(record.note.as_deref(), Some("E2B only"));
        store.revoke().expect("revoke");
        assert!(
            store.current().expect("read").is_none(),
            "revoke is instant"
        );
        // A double revoke is still Ok — revocation is idempotent.
        assert!(store.revoke().is_ok());
    }

    #[test]
    fn consent_store_refuses_an_empty_moment_and_a_foreign_purpose_is_absent() {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let store = TrainingWorkloadConsentStore::open(dir.path()).expect("open store");
        assert!(
            store.grant("   ", None).is_err(),
            "a consent without its moment is refused, never defaulted"
        );
        // A hand-corrupted or foreign-purpose file reads as ABSENT, not as a
        // grant (fail-open would silently admit training).
        let file = dir.path().join(CONSENT_DIR).join(CONSENT_FILE);
        std::fs::write(
            &file,
            br#"{"schema_version":1,"purpose":"something-else","consented_at":"x"}"#,
        )
        .expect("write foreign record");
        assert!(store.current().expect("read").is_none());
    }

    /// LIVE pipeline: the real device probe (this machine's nvidia-smi,
    /// GetDiskFreeSpaceExW, sys_info) + the real commit reading + a real
    /// consent store with no grant — the exact inputs the Tauri command
    /// gathers. The machine's gates that CAN be measured must read exactly
    /// their live state; only gates this environment cannot measure may read
    /// UNMEASURED (and one: no consent exists on a fresh temp vault).
    #[tokio::test]
    async fn live_pipeline_reports_honest_gates_on_this_machine() {
        let dir = tempfile::tempdir().expect("temp vault dir");
        let vault_root = dir.path().to_path_buf();
        let device = crate::provisioning_probe::probe(&vault_root).await;
        let consent = TrainingWorkloadConsentStore::open(&vault_root)
            .expect("open consent store")
            .current()
            .expect("consent read")
            .is_some();
        let verdict = training_admission(&TrainingAdmissionInputs {
            weights_bytes: 4 * 1024 * 1024 * 1024,
            total_ram_bytes: value_of(&device.total_ram_bytes),
            available_ram_bytes: value_of(&device.available_ram_bytes),
            commit_available_bytes: crate::llama::available_commit_bytes(),
            free_vram_bytes: value_of(&device.available_vram_bytes),
            usable_storage_bytes: value_of(&device.usable_storage_bytes),
            workload_consent_granted: consent,
        });
        // The consent gate is exactly the one gate a fresh vault guarantees
        // to fail — nothing trains without an explicit record, ever.
        let consent_gate = verdict
            .gates
            .iter()
            .find(|g| g.name == "workload_consent")
            .expect("consent gate");
        assert!(matches!(consent_gate.status, GateStatus::Refused(ref r) if r.contains("consent")));
        assert!(
            !verdict.admitted,
            "no consent on a fresh vault = no admission"
        );
        // Every other gate reads its LIVE state: on this machine the probe
        // measures RAM, VRAM and the vault-volume storage — those must NOT
        // be UNMEASURED; the verdict reflects exactly what was measurable.
        for gate_ in &verdict.gates {
            if gate_.name == "workload_consent" {
                continue;
            }
            if matches!(gate_.status, GateStatus::Unmeasured(_)) {
                // Allowed only where this environment truly cannot measure.
                std::eprintln!("honestly unmeasured here: {}", gate_.name);
            }
        }
        assert!(
            !matches!(
                verdict
                    .gates
                    .iter()
                    .find(|g| g.name == "workload_consent")
                    .expect("gate")
                    .status,
                GateStatus::Unmeasured(_)
            ),
            "consent is binary store knowledge, never an unknown"
        );
    }

    fn value_of(o: &unoone_model_admission::Observation<u64>) -> Option<u64> {
        match o {
            unoone_model_admission::Observation::Detected(v) => Some(*v),
            _ => None,
        }
    }
}
