//! Advisory only. Never starts a process or grants permission to load. The
//! native start path still checks live resources, digests and served context.
use crate::{
    llama::{
        self, AccelerationBackend, DesktopModelSelection, ModelConfig, ModelInfo, ModelManager,
    },
    provisioning::{self as p, LocalModelFile, LocalState, RingVerifier, SignedRecords},
    provisioning_probe::{now_ms, probe},
    role_plan::{rank, Sample},
};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::SystemTime,
};
use unoone_model_admission::{validate_qualification, verify_candidate, ArtifactKind, DeviceProbe};

// V1 smoke has no expiry. Limit its use as a ranking hint, not as permission.
const SMOKE_WINDOW_MS: u64 = 30 * 24 * 60 * 60 * 1000;

#[derive(PartialEq, Eq)]
pub(crate) struct Stamp(u64, SystemTime);

pub(crate) fn stamp(root: &Path, path: &Path) -> Option<Stamp> {
    if !path.starts_with(root) {
        return None;
    }
    crate::local_install::checked_path(path).ok()?;
    let m = path.metadata().ok()?;
    (m.is_file() && m.len() > 0).then_some(Stamp(m.len(), m.modified().ok()?))
}

struct Entry {
    model: ModelInfo,
    config: ModelConfig,
    digest: String,
    weights: Stamp,
    projector: Option<Stamp>,
    projector_digest: Option<String>,
    kv_bytes: u64,
    smoke: Option<p::SmokeEvidence>,
    context: u32,
    expires: u64,
}

impl Entry {
    fn current(
        &self,
        root: &Path,
        inventory: &[ModelInfo],
        device: &DeviceProbe,
        now: u64,
    ) -> bool {
        let mut rows = inventory.iter().filter(|m| m.path == self.model.path);
        let Some(m) = rows.next() else { return false };
        if stamp(root, Path::new(&m.path)).as_ref() != Some(&self.weights) {
            return false;
        }
        let budget = llama::get_context_budget(
            m.path.clone(),
            self.config.context_size,
            self.config.cache_type_k.clone(),
            self.config.cache_type_v.clone(),
        );
        now < self.expires
            && self.config.model_path == m.path
            && self.config.mmproj_path == m.mmproj_path
            && budget.granted_context == self.context
            && budget.kv_estimate_bytes == Some(self.kv_bytes)
            && self.smoke.as_ref().map_or(true, |old| {
                // A successful native start may refresh the sidecar. Do not
                // extend the original plan lifetime or replay older records.
                p::smoke_evidence(root, &self.digest, device).is_some_and(|live| {
                    smoke_valid(&live, now)
                        && (live == *old || live.captured_at_ms > old.captured_at_ms)
                })
            })
            && rows.next().is_none()
            && m.available
            && m.quantization == self.model.quantization
            && m.name == self.model.name
            && m.mmproj_path == self.model.mmproj_path
            && m.tool_capable == self.model.tool_capable
            && m.context_verified
            && m.context_length == self.model.context_length
            && digest(root.to_str().unwrap_or_default(), &m.path).as_ref() == Some(&self.digest)
            && stamp(root, Path::new(&m.path)).as_ref() == Some(&self.weights)
            && match m.mmproj_path.as_deref() {
                None => self.projector.is_none(),
                Some(path) => {
                    self.projector.is_some()
                        && self.projector_digest.is_some()
                        && digest(root.to_str().unwrap_or_default(), path) == self.projector_digest
                        && stamp(root, Path::new(path)) == self.projector
                }
            }
    }
}

struct Plan {
    root: String,
    manifest: Stamp,
    fast: Entry,
    deep: Entry,
    created: u64,
    records: SignedRecords,
    device: DeviceProbe,
    defaults: ModelConfig,
    backend: AccelerationBackend,
}

impl Plan {
    fn current(&self, inventory: &[ModelInfo]) -> bool {
        let root = Path::new(&self.root);
        if self.defaults != llama::get_model_config()
            || Some(&self.backend) != ModelManager::new().detect_backends().first()
            || self.records != p::load_signed_records(root)
        {
            return false;
        }
        let now = now_ms();
        now >= self.created
            && self.fast.current(root, inventory, &self.device, now)
            && self.deep.current(root, inventory, &self.device, now)
            && stamp(root, &root.join("manifest.json")).as_ref() == Some(&self.manifest)
            && now_ms() < self.fast.expires.min(self.deep.expires)
    }
}

// One selected root per desktop process. Overlapping boot attempts cannot
// publish out of order or reuse an earlier plan after an evidence-free boot.
static PLAN: Mutex<(u64, Option<Arc<Plan>>)> = Mutex::new((0, None));

// Inventory and manifest reads can be large. Never hold the plan mutex
// over them; reject an intervening replacement before handing out a result.
fn still_selected(plan: &Arc<Plan>) -> bool {
    PLAN.lock()
        .is_ok_and(|state| state.1.as_ref().is_some_and(|live| Arc::ptr_eq(live, plan)))
}

pub(crate) fn select_task_path(
    inventory: &[ModelInfo],
    primary_path: &str,
    complex: bool,
    required_context: u32,
) -> Option<String> {
    let plan = PLAN.lock().ok()?.1.clone()?;
    if plan.fast.model.path != primary_path || !plan.current(inventory) || !still_selected(&plan) {
        return None;
    }
    let (first, second) = if complex {
        (&plan.deep, &plan.fast)
    } else {
        (&plan.fast, &plan.deep)
    };
    let selected = [first, second]
        .into_iter()
        .find(|e| e.context >= required_context)
        .map(|e| e.model.path.clone());
    selected
}

pub(crate) fn smoke_valid(smoke: &p::SmokeEvidence, now: u64) -> bool {
    // Legacy inference_smoke substitutes 1 when usage is absent. That value
    // cannot distinguish a real one-token measurement from missing telemetry.
    (2..=8).contains(&smoke.generated_tokens)
        && smoke.content_chars > 0
        && smoke.generation_ms > 0
        && smoke.captured_at_ms > 0
        && now >= smoke.captured_at_ms
        && now - smoke.captured_at_ms < SMOKE_WINDOW_MS
}

fn sample(
    report: &p::LocalModelReport,
    file: &LocalModelFile,
    model: &ModelInfo,
    records: &SignedRecords,
    verifier: &RingVerifier,
    now: u64,
) -> Option<(Sample, u64)> {
    if !report.hash_verified
        || !report.outcome.allows_load()
        || report.context_tokens == 0
        || report.context_tokens > model.context_length
    {
        return None;
    }
    let key = file.expected_sha256.clone()?;
    let (ram, vram, ttft_ms, tokens, elapsed_ms, expires) = match report.state {
        LocalState::Unknown => return None,
        LocalState::WorksHere => {
            let s = report.smoke.as_ref().filter(|s| smoke_valid(s, now))?;
            (
                report.required_available_bytes?,
                report.gpu_offload_bytes.unwrap_or(0),
                None,
                s.generated_tokens,
                s.generation_ms,
                s.captured_at_ms.checked_add(SMOKE_WINDOW_MS)?,
            )
        }
        LocalState::Qualified => {
            let d = report
                .decision
                .as_ref()
                .filter(|d| d.eligible_now && d.context_tokens == report.context_tokens)?;
            let r = d.responsiveness.as_ref()?;
            // Same first verified candidate as decide_local. Bind the decision
            // to its exact qualification expiry and projector, not just an id.
            let candidate = records
                .candidates
                .iter()
                .filter_map(|(bytes, sig)| verify_candidate(bytes, sig, verifier).ok())
                .find(|c| {
                    c.candidate()
                        .artifacts
                        .iter()
                        .any(|a| a.kind == ArtifactKind::Weights && a.sha256 == key)
                })?;
            let c = candidate.candidate();
            if c.id != d.candidate_id
                || c.version != d.candidate_version
                || c.artifacts.len() != 1 + usize::from(file.mmproj_path.is_some())
                || c.artifacts
                    .iter()
                    .find(|a| a.kind == ArtifactKind::Projector)
                    .map(|a| &a.sha256)
                    != file.expected_mmproj_sha256.as_ref()
            {
                return None;
            }
            let q = records
                .qualifications
                .iter()
                .filter_map(|(bytes, sig)| {
                    validate_qualification(bytes, sig, verifier, &candidate).ok()
                })
                .find(|q| {
                    Some(&q.record().id) == d.evidence_ids.last()
                        && q.record().responsiveness.as_ref() == Some(r)
                })?;
            (
                d.peak_ram_bytes?.max(report.required_available_bytes?),
                d.peak_vram_bytes?
                    .max(report.gpu_offload_bytes.unwrap_or(0)),
                Some(r.first_token_p95_ms),
                r.generated_tokens,
                r.generation_ms,
                c.expires_at_ms.min(q.record().expires_at_ms),
            )
        }
    };
    (now < expires && tokens > 0 && elapsed_ms > 0).then_some((
        Sample {
            key,
            ram,
            vram,
            context: report.context_tokens,
            tools: model.tool_capable == Some(true),
            qualified: report.state == LocalState::Qualified,
            ttft_ms,
            tokens,
            elapsed_ms,
        },
        expires,
    ))
}

pub(crate) fn digest(root: &str, path: &str) -> Option<String> {
    let value = ModelManager::read_manifest_model_hash(root, path)?
        .trim()
        .to_ascii_lowercase();
    (value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())).then_some(value)
}

fn candidate(
    root: &str,
    model: ModelInfo,
    defaults: &ModelConfig,
    backend: &AccelerationBackend,
    device: &DeviceProbe,
    records: &SignedRecords,
    verifier: &RingVerifier,
) -> Option<(Sample, Entry, ModelConfig)> {
    let dir = Path::new(root);
    let weights = stamp(dir, Path::new(&model.path))?;
    let key = digest(root, &model.path)?;
    // Do not stream multi-GB weights merely to discover a missing measurement.
    if !p::smoke_evidence(dir, &key, device).is_some_and(|s| smoke_valid(&s, now_ms()))
        && !records
            .candidates
            .iter()
            .filter_map(|(bytes, sig)| verify_candidate(bytes, sig, verifier).ok())
            .any(|c| {
                c.candidate()
                    .artifacts
                    .iter()
                    .any(|a| a.kind == ArtifactKind::Weights && a.sha256 == key)
            })
    {
        return None;
    }
    let (projector, expected_mmproj_sha256) = match model.mmproj_path.as_deref() {
        Some(path) => (
            Some(stamp(dir, Path::new(path))?),
            Some(digest(root, path)?),
        ),
        None => (None, None),
    };
    let file = LocalModelFile {
        id: model.name.clone(),
        path: model.path.clone().into(),
        expected_sha256: Some(key),
        mmproj_path: model.mmproj_path.clone().map(Into::into),
        expected_mmproj_sha256,
        user_provided: model.user_provided,
    };
    let mut config = defaults.clone();
    config.model_path = model.path.clone();
    config.mmproj_path = model.mmproj_path.clone();
    // V1 smoke has no cache/context fields. It is only a digest-level
    // ranking hint on the same default path used by calibration. Never
    // transfer a row onto a smaller budget or a compact cache retry.
    config.context_size = defaults.context_size.min(model.context_length);
    let request = p::LocalRequest {
        context_tokens: config.context_size,
        cache_type_k: config.cache_type_k.clone(),
        cache_type_v: config.cache_type_v.clone(),
        gpu_layers: if *backend == AccelerationBackend::Cuda {
            config.gpu_layers
        } else {
            0
        },
    };
    let report = p::decide_local(dir, &file, device, &request, records, verifier, now_ms());
    if report.state == LocalState::Qualified {
        let expected = match backend {
            AccelerationBackend::Cuda => "cuda",
            AccelerationBackend::Vulkan => "vulkan",
            AccelerationBackend::Metal => "metal",
            AccelerationBackend::Cpu => "cpu",
        };
        if !report
            .decision
            .as_ref()?
            .backend
            .eq_ignore_ascii_case(expected)
        {
            return None;
        }
    }
    let (row, expires) = sample(&report, &file, &model, records, verifier, now_ms())?;
    config.context_size = row.context;
    Some((
        row,
        Entry {
            config: config.clone(),
            model,
            digest: file.expected_sha256?,
            weights,
            projector,
            projector_digest: file.expected_mmproj_sha256,
            kv_bytes: report.kv_estimate_bytes?,
            smoke: if report.state == LocalState::WorksHere {
                Some(report.smoke?)
            } else {
                None
            },
            context: config.context_size,
            expires,
        },
        config,
    ))
}

fn build(root: String, device: DeviceProbe) -> Option<(Plan, DesktopModelSelection)> {
    let dir = Path::new(&root);
    let manifest = stamp(dir, &dir.join("manifest.json"))?;
    let manager = ModelManager::new();
    let defaults = llama::get_model_config();
    let backend = manager.detect_backends().into_iter().next()?;
    let records = p::load_signed_records(dir);
    let verifier = RingVerifier::shipping();
    let mut inventory = manager.find_models(&root);
    inventory.retain(|m| {
        m.available && allowed_inventory(m) && m.context_verified && m.context_length > 0
    });
    inventory.sort_by(|a, b| a.path.cmp(&b.path));
    let mut options = BTreeMap::new();
    let mut rows = Vec::new();
    for model in inventory.iter().cloned() {
        if let Some((row, entry, config)) = candidate(
            &root, model, &defaults, &backend, &device, &records, &verifier,
        ) {
            // Multiple names/paths for the same weights never earn two roles.
            if !options.contains_key(&row.key) {
                options.insert(row.key.clone(), (entry, config));
                rows.push(row);
            }
        }
    }
    let pair = rank(&rows)?;
    let (fast, config) = options.remove(&pair.fast)?;
    let (deep, _) = options.remove(&pair.deep)?;
    let created = now_ms();
    let selected = DesktopModelSelection {
        reason: format!("Measured local roles: {} (fast, {} tokens), {} (deep, {} tokens). Residency requires live admission.", fast.model.name, fast.context, deep.model.name, deep.context),
        model: fast.model.clone(), config,
    };
    let plan = Plan {
        root,
        manifest,
        fast,
        deep,
        created,
        records,
        device,
        defaults,
        backend,
    };
    plan.current(&inventory).then_some((plan, selected))
}

pub(crate) async fn boot_pair(root: &str) -> Option<DesktopModelSelection> {
    let epoch = {
        let mut state = PLAN.lock().ok()?;
        *state = (state.0.wrapping_add(1), None);
        state.0
    };
    let device = probe(Path::new(root)).await;
    let root = root.to_owned();
    let (plan, selection) = tokio::task::spawn_blocking(move || build(root, device))
        .await
        .ok()??;
    let mut state = PLAN.lock().ok()?;
    if state.0 != epoch {
        return None;
    }
    state.1 = Some(Arc::new(plan));
    Some(selection)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_models_remain_manual_and_never_enter_smartdeploy_pair() {
        let base = ModelInfo {
            name: "model-test".into(),
            model_type: "test-architecture".into(),
            quantization: "Q4_K_M".into(),
            user_provided: false,
            file_size_gb: 1.0,
            context_length: 4096,
            context_verified: true,
            available: true,
            path: "MODELS/DESKTOP/test/model.gguf".into(),
            mmproj_path: None,
            mmproj_candidates: Vec::new(),
            tool_capable: None,
            moe: None,
            artifact_role: "unknown".into(),
        };
        assert!(allowed_inventory(&base));

        let mut user_model = base;
        user_model.user_provided = true;
        assert!(user_model.available);
        assert!(user_model.context_verified);
        assert!(!allowed_inventory(&user_model));
    }

    #[test]
    fn smoke_rejects_ambiguous_counts_and_clock_skew() {
        let mut smoke = p::SmokeEvidence {
            schema_version: 1,
            sha256: "a".repeat(64),
            generated_tokens: 2,
            generation_ms: 20,
            content_chars: 2,
            captured_at_ms: 100,
            os: "test".into(),
            total_ram_bytes: 1 << 30,
        };
        assert!(smoke_valid(&smoke, 100));
        assert!(!smoke_valid(&smoke, 99));
        assert!(!smoke_valid(&smoke, 100 + SMOKE_WINDOW_MS));
        smoke.generated_tokens = 1;
        assert!(!smoke_valid(&smoke, 101));
    }
}

/// Role inventory is an admission input, not permission to load. Require
/// declared, measured and verified evidence in candidate() for either role.
pub(crate) fn allowed_inventory(m: &ModelInfo) -> bool {
    m.available && !m.user_provided && m.context_verified && m.context_length >= 512
}
pub(crate) fn config_for(path: &str) -> Option<ModelConfig> {
    let plan = PLAN.lock().ok()?.1.clone()?;
    let entry = [&plan.fast, &plan.deep]
        .into_iter()
        .find(|e| e.model.path == path)?;
    let inventory = ModelManager::new().find_models(&plan.root);
    (plan.current(&inventory) && still_selected(&plan)).then(|| entry.config.clone())
}
