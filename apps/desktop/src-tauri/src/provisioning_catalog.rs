//! Publisher-controlled release. The *entire* bounded envelope (including origin,
//! domain labels and attestations), identity and native probe binary are pinned
//! independently of installation data. No runtime environment value selects trust pins.
use super::*;
use crate::provisioning_download::{self as dl, DownloadOrigin, TransferGuard};
use crate::provisioning_probe::now_ms;
use serde::Deserialize;
use std::{collections::BTreeSet, sync::atomic::AtomicBool};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    schema_version: u32,
    origin: String,
    records: Vec<SignedRecordFile>,
}
struct Catalog {
    verifier: RingVerifier,
    origin: String,
    candidates: Vec<VerifiedCandidate>,
    qualifications: Vec<ValidatedQualification>,
    digest: String,
}
fn digest32(value: &str) -> Result<[u8; 32], String> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(value, &mut bytes).map_err(|_| BLOCKED)?;
    if bytes == [0; 32] {
        return Err(BLOCKED.into());
    }
    Ok(bytes)
}
fn origin(value: &str) -> Result<DownloadOrigin, String> {
    let url = reqwest::Url::parse(value).map_err(|_| BLOCKED)?;
    if !value.ends_with('/') || url.as_str() != value || url.domain().is_none() {
        return Err(BLOCKED.into());
    }
    DownloadOrigin::https(
        value,
        BTreeSet::from([url.domain().ok_or(BLOCKED)?.to_owned()]),
    )
    .map_err(|_| BLOCKED.into())
}
fn pair(c: &CatalogCandidate) -> Result<(), String> {
    dl::check_layout(&c.artifacts).map_err(|_| BLOCKED)?;
    let mut counts = [0; 4];
    let mut hashes = BTreeSet::new();
    for a in &c.artifacts {
        if !hashes.insert(&a.sha256) {
            return Err(BLOCKED.into());
        }
        match (&a.kind, a.format.as_str()) {
            (ArtifactKind::Weights, "gguf") => counts[0] += 1,
            (ArtifactKind::Other, "embedding-gguf") => counts[1] += 1,
            (ArtifactKind::Other, "runtime-executable") => counts[2] += 1,
            (ArtifactKind::Projector, "gguf") => counts[3] += 1,
            (ArtifactKind::Other, "runtime-library") => (),
            _ => return Err(BLOCKED.into()),
        }
    }
    if c.role != ModelRole::General
        || !matches!(counts, [1, 1, 1, 0 | 1])
        || !c.capabilities.contains(&Capability::Chat)
        || !matches!(
            c.memory.kv_format.as_str(),
            "q8_0" | "f16" | "bf16" | "q4_0"
        )
        || c.licences
            .iter()
            .any(|l| l.distribution != DistributionPermission::Approved)
    {
        return Err(BLOCKED.into());
    }
    Ok(())
}
fn parse_release(
    bytes: &[u8],
    pin: &str,
    public: &str,
    key_id: &str,
    signature: &str,
) -> Result<Catalog, String> {
    if bytes.len() > MAX_WIRE_BYTES || digest32(pin)? != <[u8; 32]>::from(Sha256::digest(bytes)) {
        return Err(BLOCKED.into());
    }
    let key = digest32(public)?;
    let signature = STANDARD.decode(signature).map_err(|_| BLOCKED)?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(bytes, &signature)
        .map_err(|_| BLOCKED)?;
    let release: Release = decode(bytes).map_err(|_| BLOCKED)?;
    if release.schema_version != 1 || !(2..=64).contains(&release.records.len()) {
        return Err(BLOCKED.into());
    }
    origin(&release.origin)?;
    let (mut raw_candidates, mut raw_qualifications) = (Vec::new(), Vec::new());
    let mut pins = Vec::new();
    let mut seen = BTreeSet::new();
    for record in release.records {
        let (domain, items) = match record.domain.as_str() {
            "CATALOG_CANDIDATE_V1" => (SignedDomain::CatalogCandidateV1, &mut raw_candidates),
            "QUALIFICATION_RECORD_V1" => {
                (SignedDomain::QualificationRecordV1, &mut raw_qualifications)
            }
            _ => return Err(BLOCKED.into()),
        };
        let payload = STANDARD
            .decode(record.payload_base64)
            .map_err(|_| BLOCKED)?;
        let digest: [u8; 32] = Sha256::digest(&payload).into();
        if !seen.insert(digest) || record.attestation.key_id != key_id {
            return Err(BLOCKED.into());
        }
        pins.push(TrustedPayload {
            domain,
            key_id: key_id.into(),
            public_key: key,
            payload_sha256: digest,
        });
        items.push((payload, record.attestation));
    }
    let verifier = RingVerifier::configured(pins);
    let mut candidates = Vec::new();
    let mut ids = BTreeSet::new();
    for (bytes, a) in raw_candidates {
        let c = verify_candidate(&bytes, &a, &verifier).map_err(|_| BLOCKED)?;
        pair(c.candidate())?;
        if !ids.insert(c.candidate().id.clone()) {
            return Err(BLOCKED.into());
        }
        candidates.push(c);
    }
    let mut qualifications = Vec::new();
    let mut qids = BTreeSet::new();
    for (bytes, a) in raw_qualifications {
        let q = candidates
            .iter()
            .find_map(|c| validate_qualification(&bytes, &a, &verifier, c).ok())
            .ok_or(BLOCKED)?;
        if q.record().kind != QualificationKind::PhysicalDevice
            || !qids.insert(q.record().id.clone())
        {
            return Err(BLOCKED.into());
        }
        qualifications.push(q);
    }
    for c in &candidates {
        let required = &c.candidate().qualification_record_ids;
        if required.is_empty()
            || required.iter().any(|id| {
                !qualifications
                    .iter()
                    .any(|q| q.record().id == *id && q.record().scope.candidate == *c.candidate())
            })
        {
            return Err(BLOCKED.into());
        }
    }
    Ok(Catalog {
        verifier,
        origin: release.origin,
        candidates,
        qualifications,
        digest: pin.into(),
    })
}
fn sibling(name: &str) -> Result<PathBuf, String> {
    let path = std::env::current_exe()
        .map_err(|_| BLOCKED)?
        .with_file_name(name);
    safe_regular_file(&path)?;
    Ok(path)
}
fn probe_pin() -> Result<[u8; 32], String> {
    digest32(option_env!("UNOONE_PROBE_SHA256").ok_or(BLOCKED)?)
}
fn shipping() -> Result<Catalog, String> {
    let pin = option_env!("UNOONE_CATALOG_SHA256").ok_or(BLOCKED)?;
    let public = option_env!("UNOONE_CATALOG_ED25519_HEX").ok_or(BLOCKED)?;
    let key_id = option_env!("UNOONE_CATALOG_KEY_ID").ok_or(BLOCKED)?;
    probe_pin()?;
    let mut bytes = Vec::new();
    fs::File::open(sibling("unoone-catalog-v1.json")?)
        .map_err(|_| BLOCKED)?
        .take(MAX_WIRE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| BLOCKED)?;
    let catalog = parse_release(
        &bytes,
        pin,
        public,
        key_id,
        option_env!("UNOONE_CATALOG_SIGNATURE").ok_or(BLOCKED)?,
    )?;
    let exe = option_env!("UNOONE_EMBED_EXE_SHA256").ok_or(BLOCKED)?;
    digest32(exe)?;
    for item in &catalog.candidates {
        let c = item.candidate();
        if c.runtime.backend != "cpu"
            || c.runtime.os != "windows"
            || c.memory.peak_vram_bytes != 0
            || c.artifacts.iter().any(|a| match a.format.as_str() {
                "runtime-executable" => a.id != "llama-server.exe" || a.sha256 != exe,
                "embedding-gguf" => {
                    a.sha256 != "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135"
                }
                "runtime-library" => !a.id.ends_with(".dll"),
                _ => false,
            })
        {
            return Err(BLOCKED.into());
        }
    }
    Ok(catalog)
}
pub(super) fn verifier() -> RingVerifier {
    shipping()
        .map(|c| c.verifier)
        .unwrap_or_else(|_| RingVerifier::configured(vec![]))
}
#[cfg(test)]
pub fn require_shipping_admission() -> Result<(), String> {
    shipping().map(|_| ())
}

// Probe extension only fills observations absent from the desktop sensor. It
// cannot substitute RAM, free storage, OS, ABI, CPU flags or supply a decision.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Supplement {
    nonce: String,
    device_class: Observation<String>,
    unified_memory: Observation<bool>,
    low_memory_threshold_bytes: Observation<u64>,
    native_budget_bytes: Observation<u64>,
    heap_budget_bytes: Observation<u64>,
    thermal: Observation<ThermalState>,
    backends: Vec<BackendProbe>,
    network: NetworkState,
}
async fn snapshot(root: &Path) -> Result<(DeviceProbe, NetworkState), String> {
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;
    let path = sibling(if cfg!(windows) {
        "unoone-admission-probe.exe"
    } else {
        "unoone-admission-probe"
    })?;
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1);
    }
    let mut file = opts.open(&path).map_err(|_| BLOCKED)?;
    let mut hash = Sha256::new();
    if std::io::copy(&mut Read::take(&mut file, 64 * 1024 * 1024 + 1), &mut hash)
        .map_err(|_| BLOCKED)?
        > 64 * 1024 * 1024
        || <[u8; 32]>::from(hash.finalize()) != probe_pin()?
    {
        return Err("Admission probe integrity failure".into());
    }
    let nonce = uuid::Uuid::new_v4().to_string();
    let mut cmd = tokio::process::Command::new(&path);
    crate::console_child::hide_console_tokio(&mut cmd);
    cmd.env_clear()
        .current_dir(path.parent().ok_or(BLOCKED)?)
        .arg(&nonce)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    if let Some(s) = std::env::var_os("SystemRoot") {
        cmd.env("SystemRoot", s);
    }
    let mut child = cmd.spawn().map_err(|_| "Cannot start admission probe")?;
    let mut output = child.stdout.take().ok_or(BLOCKED)?.take(16385);
    let mut bytes = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        output.read_to_end(&mut bytes).await.map_err(|_| BLOCKED)?;
        if bytes.len() > 16384 || !child.wait().await.map_err(|_| BLOCKED)?.success() {
            return Err(BLOCKED);
        }
        Ok(())
    })
    .await
    .map_err(|_| "Admission probe timeout")??;
    let s: Supplement = decode(&bytes).map_err(|_| "Invalid admission probe result")?;
    if s.nonce != nonce || s.backends.len() > 16 {
        return Err(BLOCKED.into());
    }
    let mut p = crate::provisioning_probe::cpu_probe(root).await;
    p.device_class = s.device_class;
    p.unified_memory = s.unified_memory;
    p.low_memory_threshold_bytes = s.low_memory_threshold_bytes;
    p.native_budget_bytes = s.native_budget_bytes;
    p.heap_budget_bytes = s.heap_budget_bytes;
    p.thermal = s.thermal;
    p.backends = s.backends;
    Ok((p, s.network))
}

#[derive(Debug, Clone, Serialize)]
pub struct ApprovedPlan {
    pub id: String,
    pub version: String,
    pub origin: String,
    pub download_bytes: u64,
    pub store_bytes: u64,
    pub licences: Vec<Licence>,
    pub plan_sha256: String,
    pub expires_at_ms: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovedBundle {
    pub directory: PathBuf,
    pub candidate: CatalogCandidate,
    pub weights: PathBuf,
    pub projector: Option<PathBuf>,
    pub embedding: PathBuf,
    pub runtime: PathBuf,
}
fn bundle(directory: PathBuf, c: &CatalogCandidate) -> Result<ApprovedBundle, String> {
    pair(c)?;
    let path = |kind: ArtifactKind, format: &str| {
        c.artifacts
            .iter()
            .find(|a| a.kind == kind && a.format == format)
            .map(|a| directory.join(&a.id))
    };
    Ok(ApprovedBundle {
        weights: path(ArtifactKind::Weights, "gguf").ok_or(BLOCKED)?,
        projector: path(ArtifactKind::Projector, "gguf"),
        embedding: path(ArtifactKind::Other, "embedding-gguf").ok_or(BLOCKED)?,
        runtime: path(ArtifactKind::Other, "runtime-executable").ok_or(BLOCKED)?,
        candidate: c.clone(),
        directory,
    })
}
fn candidate_digest(c: &CatalogCandidate) -> Result<String, String> {
    Ok(hex::encode(Sha256::digest(
        serde_json::to_vec(c).map_err(|_| BLOCKED)?,
    )))
}
// Credit this candidate's own staging slot only: its entire eventual size
// is already charged in storage_reservation. Count old and interrupted bundles.
fn occupied(root: &Path, c: &CatalogCandidate) -> Result<u64, String> {
    let store = root.join("model-provisioning-bundles");
    crate::local_install::checked_path(&store)?;
    if !store.try_exists().map_err(|_| BLOCKED)? {
        return Ok(0);
    }
    crate::local_install::private_owner(&store)?;
    let id = candidate_digest(c)?;
    let published = store.join(format!("{id}.staged"));
    let staging = store.join(format!("{id}.partial"));
    let mut bytes = 0u64;
    let mut count = 0;
    for e in fs::read_dir(&store).map_err(|_| BLOCKED)? {
        let path = e.map_err(|_| BLOCKED)?.path();
        crate::local_install::checked_path(&path)?;
        if path == store.join("transfer.lock") {
            safe_regular_file(&path)?;
            continue;
        }
        crate::local_install::private_owner(&path)?;
        let mut slot = 0u64;
        for entry in fs::read_dir(&path).map_err(|_| BLOCKED)? {
            count += 1;
            if count > 8192 {
                return Err("Too many bundle files".into());
            }
            let item = entry.map_err(|_| BLOCKED)?.path();
            safe_regular_file(&item)?;
            slot = slot
                .checked_add(fs::metadata(&item).map_err(|_| BLOCKED)?.len())
                .ok_or(BLOCKED)?;
        }
        if path == published || path == staging {
            if slot > storage_reservation(c).ok_or(BLOCKED)?
                || (published.try_exists().map_err(|_| BLOCKED)?
                    && staging.try_exists().map_err(|_| BLOCKED)?)
            {
                return Err(BLOCKED.into());
            }
        } else {
            bytes = bytes.checked_add(slot).ok_or(BLOCKED)?;
        }
    }
    Ok(bytes)
}
// Translate free >= reservation - already-written into the equivalent
// comparison used by evaluate(). Never mutate the actual hardware report,
// share credit between candidates, or change the signed plan/policy cap.
fn reservation_probe(
    root: &Path,
    c: &CatalogCandidate,
    probe: &DeviceProbe,
) -> Result<DeviceProbe, String> {
    let mut view = probe.clone();
    let store = root.join("model-provisioning-bundles");
    crate::local_install::checked_path(&store)?;
    if !store.try_exists().map_err(|_| BLOCKED)? {
        return Ok(view);
    }
    let id = candidate_digest(c)?;
    let staged = store.join(format!("{id}.staged"));
    let partial = store.join(format!("{id}.partial"));
    let published = staged.try_exists().map_err(|_| BLOCKED)?;
    let slot = match (published, partial.try_exists().map_err(|_| BLOCKED)?) {
        (true, true) => return Err(BLOCKED.into()),
        (false, false) => return Ok(view),
        (true, false) => &staged,
        (false, true) => &partial,
    };
    crate::local_install::private_owner(&store)?;
    let credit = dl::slot_credit(slot, &c.artifacts, published)
        .map_err(|e| format!("Invalid bundle slot: {e:?}"))?;
    if let Observation::Detected(bytes) | Observation::Tested(bytes) =
        &mut view.usable_storage_bytes
    {
        *bytes = bytes.checked_add(credit).ok_or(BLOCKED)?;
    }
    Ok(view)
}

// The standalone bridge includes this catalog without the Tauri crate root.
// Compile the identical policy source there, not a mock or relaxed test gate.
#[cfg(test)]
#[path = "desktop_model_policy.rs"]
mod startup_policy;
#[cfg(not(test))]
use crate::desktop_model_policy as startup_policy;

// Before transfer only the signed reservation and sizes are available. The
// pinned Windows probe's native budget is min(available virtual, free commit).
// Reuse the launch gate without GPU credit; never substitute a smaller grant.
fn startup_shape(c: &CatalogCandidate, p: &DeviceProbe) -> Result<(), Reason> {
    use startup_policy::{tier, Tier};
    let weights = c
        .artifacts
        .iter()
        .find(|a| a.kind == ArtifactKind::Weights)
        .ok_or(Reason::InvalidInput)?;
    // activation::layout publishes the candidate id as name and gguf as
    // quantization. Match the managed subset of llama::local_auto_boot_eligible.
    if weights.format != "gguf"
        || !matches!(
            tier(&c.id),
            None | Some(Tier::TwelveB | Tier::E4B | Tier::E2B)
        )
    {
        return Err(Reason::CapabilityMismatch);
    }
    let total = *p.total_ram_bytes.measured().ok_or(Reason::UnknownProbe)?;
    let available = *p
        .available_ram_bytes
        .measured()
        .ok_or(Reason::UnknownProbe)?;
    let commit = *p
        .native_budget_bytes
        .measured()
        .ok_or(Reason::UnknownProbe)?;
    let m = &c.memory;
    // Check only the host ceiling here. The artifact ceiling is independently
    // checked below, once its digest-verified bytes exist.
    let host_only = crate::gguf_meta::GgufMeta {
        context_length: Some(m.context_tokens),
        ..Default::default()
    };
    let budget = crate::gguf_meta::derive_context_budget(
        Some(&host_only),
        m.context_tokens,
        Some(total >> 30),
        Some(&m.kv_format),
        Some(&m.kv_format),
    );
    if m.context_tokens < 512 || budget.granted_context != m.context_tokens {
        return Err(Reason::ContextMismatch);
    }
    let projector = c
        .artifacts
        .iter()
        .find(|a| a.kind == ArtifactKind::Projector)
        .map_or(0, |a| a.installed_bytes);
    let tier = tier(&c.id).unwrap_or(Tier::GenericGGUF);
    if !startup_policy::fits(
        tier,
        gib(total),
        gib(weights.installed_bytes),
        gib(projector),
        gib(m.kv_ram_bytes),
    ) {
        return Err(Reason::PermanentMemoryMisfit);
    }
    let need = available_ram_need(weights.installed_bytes, None, projector, m.kv_ram_bytes)
        .ok_or(Reason::ArithmeticOverflow)?;
    if need > available || need > commit {
        return Err(Reason::MemoryPressure);
    }
    Ok(())
}

fn exact_shape(c: &CatalogCandidate, meta: &crate::gguf_meta::GgufMeta) -> Result<(), String> {
    let m = &c.memory;
    let budget = crate::gguf_meta::derive_context_budget(
        Some(meta),
        m.context_tokens,
        Some(u64::MAX),
        Some(&m.kv_format),
        Some(&m.kv_format),
    );
    if budget.native_context.is_none()
        || budget.granted_context != m.context_tokens
        || !budget
            .kv_estimate_bytes
            .is_some_and(|n| n > 0 && n <= m.kv_ram_bytes)
    {
        return Err(
            "GGUF trained context or cache shape does not support the signed profile".into(),
        );
    }
    Ok(())
}

fn verify_shape(b: &ApprovedBundle) -> Result<(), String> {
    exact_shape(&b.candidate, &crate::gguf_meta::read_metadata(&b.weights)?)
}

fn request(c: &CatalogCandidate) -> AdmissionRequest {
    AdmissionRequest {
        schema_version: SCHEMA_VERSION,
        capabilities: c.capabilities.clone(),
        languages: vec!["en".into()],
        context_tokens: c.memory.context_tokens,
        kv_format: c.memory.kv_format.clone(),
        parallel_agents: 1,
    }
}
fn decisions(
    root: &Path,
    catalog: &Catalog,
    probe: &DeviceProbe,
    now: u64,
) -> Result<Vec<Decision>, String> {
    catalog
        .candidates
        .iter()
        .map(|c| {
            let view = reservation_probe(root, c.candidate(), probe)?;
            let mut decision = evaluate(
                c,
                &view,
                &request(c.candidate()),
                &catalog.qualifications,
                None,
                now,
            );
            if decision.eligible_now {
                if let Err(reason) = startup_shape(c.candidate(), &view) {
                    decision.eligible_now = false;
                    if !matches!(reason, Reason::MemoryPressure | Reason::UnknownProbe) {
                        decision.status = DecisionStatus::Unsupported;
                    }
                    decision.reasons.retain(|r| *r != Reason::Admitted);
                    decision.reasons.push(reason);
                }
            }
            Ok(decision)
        })
        .collect()
}
pub(super) async fn assess(root: &Path) -> Result<(DeviceProbe, Vec<Decision>), String> {
    let catalog = shipping()?;
    let (probe, _) = snapshot(root).await?;
    let decisions = decisions(root, &catalog, &probe, now_ms())?;
    Ok((probe, decisions))
}
struct Selection {
    plan: ApprovedPlan,
    candidate: VerifiedCandidate,
    qualifications: Vec<ValidatedQualification>,
    policy: StandingDownloadPolicy,
}
fn select(root: &Path, catalog: Catalog, p: &DeviceProbe, now: u64) -> Result<Selection, String> {
    let d = decisions(root, &catalog, p, now)?;
    let id = rank_choices(&catalog.candidates, &d, ModelRole::General)
        .primary
        .ok_or_else(|| {
            format!(
                "No eligible signed pair: {:?}",
                d.iter().map(|v| &v.reasons).collect::<Vec<_>>()
            )
        })?;
    let candidate = catalog
        .candidates
        .into_iter()
        .find(|c| c.candidate().id == id)
        .ok_or(BLOCKED)?;
    let c = candidate.candidate();
    let download = download_bytes(c).ok_or(BLOCKED)?;
    let store = storage_reservation(c)
        .and_then(|n| n.checked_add(occupied(root, c).ok()?))
        .ok_or(BLOCKED)?;
    let mut plan = ApprovedPlan {
        id,
        version: c.version.clone(),
        origin: catalog.origin,
        download_bytes: download,
        store_bytes: store,
        licences: c.licences.clone(),
        plan_sha256: String::new(),
        expires_at_ms: c.expires_at_ms,
    };
    let fingerprint =
        serde_json::to_vec(&("INITIAL_GENERAL_UNMETERED_V1", catalog.digest, &plan, c))
            .map_err(|_| BLOCKED)?;
    plan.plan_sha256 = hex::encode(Sha256::digest(fingerprint));
    let policy = StandingDownloadPolicy {
        schema_version: 1,
        id: plan.plan_sha256.clone(),
        revision: 1,
        not_before_ms: 0,
        expires_at_ms: plan.expires_at_ms,
        allowed_networks: vec![NetworkKind::Wifi, NetworkKind::Ethernet],
        allow_metered: false,
        max_model_store_bytes: store,
        max_download_bytes: download,
        accepted_licences: c.licences.clone(),
        model_rules: vec![ModelRule {
            model_id: c.id.clone(),
            versions: VersionRule::Exact(vec![c.version.clone()]),
            runtime: c.runtime.runtime.clone(),
            allowed_capabilities: c.capabilities.clone(),
            max_download_bytes: download,
        }],
        allow_initial_general: true,
        allow_needed_specialist: false,
        allow_updates: false,
        allow_recovery: false,
    };
    Ok(Selection {
        plan,
        candidate,
        qualifications: catalog.qualifications,
        policy,
    })
}
async fn current(root: &Path) -> Result<Selection, String> {
    let catalog = shipping()?;
    crate::local_install::private_owner(root)?;
    let (probe, _) = snapshot(root).await?;
    select(root, catalog, &probe, now_ms())
}
pub async fn approved_plan(root: &Path) -> Result<ApprovedPlan, String> {
    Ok(current(root).await?.plan)
}
pub async fn approve_plan(root: &Path, plan_sha256: &str) -> Result<(), String> {
    let selection = current(root).await?;
    if selection.plan.plan_sha256 != plan_sha256 {
        return Err("Admission changed; review the current plan again".into());
    }
    LocalConsentStore::open(root)?.approve_from_native(&selection.policy)
}

struct StreamAuthority<'a>(&'a LocalConsentStore);
impl StandingPolicyAuthority for StreamAuthority<'_> {
    fn validate_local_approval(
        &self,
        policy: &StandingDownloadPolicy,
    ) -> Result<(), ContractError> {
        if &self.0.read_policy()? != policy {
            return Err(ContractError::VerificationFailed);
        }
        let now = now_ms();
        if now < policy.not_before_ms || now >= policy.expires_at_ms {
            return Err(ContractError::Expired);
        }
        Ok(())
    }
}
// Short-lived measured observations during streaming, never a cached grant.
// Strong boundaries always sample again, including immediately before rename.
struct NativeTransferGate<'a> {
    root: &'a Path,
    selection: &'a Selection,
    consent: LocalConsentStore,
    latest: tokio::sync::Mutex<Option<(std::time::Instant, DeviceProbe, NetworkState, u64)>>,
}
impl<'a> NativeTransferGate<'a> {
    fn open(root: &'a Path, selection: &'a Selection) -> Result<Self, String> {
        Ok(Self {
            root,
            selection,
            consent: LocalConsentStore::open(root)?,
            latest: tokio::sync::Mutex::new(None),
        })
    }
    async fn check(&self, fresh: bool) -> Result<(), String> {
        let mut latest = self.latest.lock().await;
        let s = self.selection;
        let refresh = fresh
            || !latest
                .as_ref()
                .is_some_and(|(at, ..)| at.elapsed() < std::time::Duration::from_secs(2));
        if refresh {
            let occupied_bytes = occupied(self.root, s.candidate.candidate())?;
            let (p, n) = snapshot(self.root).await?;
            let view = reservation_probe(self.root, s.candidate.candidate(), &p)?;
            startup_shape(s.candidate.candidate(), &view)
                .map_err(|r| format!("Startup admission changed: {r:?}"))?;
            *latest = Some((std::time::Instant::now(), view, n, occupied_bytes));
        }
        let (_, p, n, bytes) = latest.as_ref().ok_or(BLOCKED)?;
        // Windows directory ACL checks spawn a system process: repeat those on
        // each full sample, not twice per TCP frame. Still open and compare the
        // protected grant file at *every* chunk, including after a slow read.
        let grant = if refresh {
            self.consent.grant()
        } else {
            NativePolicyGrant::from_local_store(s.policy.clone(), &StreamAuthority(&self.consent))
        }
        .map_err(|_| "Local consent missing, expired or revoked")?;
        if grant.policy() != &s.policy {
            return Err("Plan changed; renewed approval required".into());
        }
        let req = request(s.candidate.candidate());
        let ctx = DownloadContext {
            admission: AdmissionContext {
                probe: p,
                request: &req,
                qualifications: &s.qualifications,
                preflight: None,
                now_ms: now_ms(),
            },
            grant: Some(&grant),
            purpose: DownloadPurpose::InitialGeneral,
            network: n,
            current_model_store_bytes: *bytes,
        };
        ctx.check(&s.candidate)
            .map_err(|e| format!("Download paused: {e:?}"))?;
        Ok(())
    }
}
impl TransferGuard for NativeTransferGate<'_> {
    async fn checkpoint(&self) -> Result<(), dl::DownloadError> {
        self.check(true).await.map_err(dl::DownloadError::Policy)
    }
    async fn chunk(&self) -> Result<(), dl::DownloadError> {
        self.check(false).await.map_err(dl::DownloadError::Policy)
    }
}
pub async fn download_approved(
    root: &Path,
    cancel: &AtomicBool,
    progress: impl Fn(u64, u64) + Send + Sync,
) -> Result<ApprovedBundle, String> {
    let s = current(root).await?;
    let gate = NativeTransferGate::open(root, &s)?;
    let staged = dl::stage_bundle(
        root,
        &s.candidate,
        &origin(&s.plan.origin)?,
        &gate,
        cancel,
        progress,
    )
    .await
    .map_err(|e| format!("Acquisition stopped: {e:?}"))?;
    let result = bundle(staged.directory, s.candidate.candidate())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        safe_regular_file(&result.runtime)?;
        fs::set_permissions(&result.runtime, fs::Permissions::from_mode(0o700))
            .map_err(|e| e.to_string())?;
    }
    verify_shape(&result)?;
    Ok(result)
}
pub async fn recheck_approved(root: &Path, approved: &ApprovedBundle) -> Result<(), String> {
    let s = current(root).await?;
    let c = s.candidate.candidate();
    let directory = root
        .join("model-provisioning-bundles")
        .join(format!("{}.staged", candidate_digest(c)?));
    if bundle(directory, c)? != *approved {
        return Err("Bundle differs from admitted plan".into());
    }
    crate::local_install::private_owner(&approved.directory)?;
    dl::verify_tree(&approved.directory, &c.artifacts, &AtomicBool::new(false))
        .map_err(|_| "Bundle integrity failure")?;
    verify_shape(approved)?;
    NativeTransferGate::open(root, &s)?.check(true).await
}

fn require_installed(
    catalog: &Catalog,
    c: &CatalogCandidate,
    p: &DeviceProbe,
    now: u64,
) -> Result<(), String> {
    let signed = catalog
        .candidates
        .iter()
        .find(|v| v.candidate() == c)
        .ok_or("Installed pair is not in this release")?;
    startup_shape(c, p).map_err(|r| format!("Installed startup admission refused: {r:?}"))?;
    let d = evaluate(signed, p, &request(c), &catalog.qualifications, None, now);
    if !d.eligible_now
        || d.evidence_ids.is_empty()
        || !matches!(
            d.status,
            DecisionStatus::Recommended | DecisionStatus::SupportedWithLimits
        )
    {
        return Err(format!("Installed pair admission refused: {:?}", d.reasons));
    }
    Ok(())
}

/// One cold-pair admission, before either process consumes its share of the
/// signed combined peak. The launcher must bind both KV flags and the granted
/// context to this exact profile and keep its verified file handles pinned.
/// Local use does not need a download grant or a connected network.
pub async fn admit_installed(root: &Path, c: &CatalogCandidate) -> Result<(), String> {
    let catalog = shipping()?;
    if !catalog.candidates.iter().any(|v| v.candidate() == c) {
        return Err(BLOCKED.into());
    }
    crate::local_install::private_owner(root)?;
    let store = root.join("model-provisioning-bundles");
    crate::local_install::private_owner(&store)?;
    let dir = store.join(format!("{}.staged", candidate_digest(c)?));
    crate::local_install::private_owner(&dir)?;
    let installed = bundle(dir.clone(), c)?;
    let artifacts = c.artifacts.clone();
    tokio::task::spawn_blocking(move || dl::verify_tree(&dir, &artifacts, &AtomicBool::new(false)))
        .await
        .map_err(|_| "Installed verification interrupted")?
        .map_err(|_| "Installed bundle integrity failure")?;
    verify_shape(&installed)?;
    // Probe after potentially long hashing; do not reuse setup observations.
    let (probe, _) = snapshot(root).await?;
    let view = reservation_probe(root, c, &probe)?;
    require_installed(&catalog, c, &view, now_ms())
}

// Membership is for identity checks only; it is never a load authorization.
// Offline re-open requires a byte-equivalent candidate in the release pinned by the binary.
pub(super) fn contains(c: &CatalogCandidate) -> bool {
    let now = now_ms();
    now < c.expires_at_ms
        && shipping().is_ok_and(|r| {
            r.qualifications.iter().any(|v| {
                let q = v.record();
                q.scope.candidate == *c && q.issued_at_ms <= now && now < q.expires_at_ms
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::{json, Value};
    fn fixture() -> (Value, Ed25519KeyPair, DeviceProbe) {
        fixture_named("synthetic-general")
    }
    fn fixture_named(id: &str) -> (Value, Ed25519KeyPair, DeviceProbe) {
        let f: Value = serde_json::from_str(include_str!(
            "../../../../packages/model-admission/tests/fixtures/admission-v1.json"
        ))
        .unwrap();
        let mut c = f["candidate"].clone();
        c["id"] = json!(id);
        let mut q = f["qualification"].clone();
        let mut p: DeviceProbe = serde_json::from_value(f["probe"].clone()).unwrap();
        p.captured_at_ms = now_ms();
        c["expires_at_ms"] = json!(p.captured_at_ms + 600000);
        c["capabilities"] = json!(["CHAT"]);
        c["memory"]["kv_format"] = json!("q8_0");
        for (i, (kind, format, id)) in [
            ("WEIGHTS", "gguf", "chat.gguf"),
            ("OTHER", "embedding-gguf", "embed.gguf"),
            ("OTHER", "runtime-executable", "llama-server.exe"),
        ]
        .into_iter()
        .enumerate()
        {
            let a = &mut c["artifacts"][i];
            a["id"] = json!(id);
            a["kind"] = json!(kind);
            a["format"] = json!(format);
            a["sha256"] = json!(hex::encode(Sha256::digest(id.as_bytes())));
            a["download_bytes"] = json!(id.len());
            a["installed_bytes"] = json!(id.len());
        }
        q["scope"]["candidate"] = c.clone();
        q["expires_at_ms"] = json!(p.captured_at_ms + 300000);
        q["tested_capabilities"] = c["capabilities"].clone();
        let pair = Ed25519KeyPair::from_seed_unchecked(&[83; 32]).unwrap();
        let record = |domain: &str, v: Value| {
            let bytes = serde_json::to_vec(&v).unwrap();
            json!({"domain":domain,"payload_base64":STANDARD.encode(&bytes),"attestation":{"key_id":"fixture","algorithm":"Ed25519","signature":STANDARD.encode(pair.sign(&bytes).as_ref())}})
        };
        let envelope = json!({"schema_version":1,"origin":"https://example.invalid/","records":[record("CATALOG_CANDIDATE_V1",c),record("QUALIFICATION_RECORD_V1",q)]});
        (envelope, pair, p)
    }
    fn signed(e: &Value, k: &Ed25519KeyPair) -> Result<Catalog, String> {
        let b = serde_json::to_vec(e).unwrap();
        parse_release(
            &b,
            &hex::encode(Sha256::digest(&b)),
            &hex::encode(k.public_key().as_ref()),
            "fixture",
            &STANDARD.encode(k.sign(&b).as_ref()),
        )
    }
    #[test]
    fn rejects_changed_origin_repin_bad_inner_sig_duplicate_and_wrong_domain() {
        let (e, k, _) = fixture();
        assert!(signed(&e, &k).is_ok());
        let mut copy = e.clone();
        copy["origin"] = json!("https://other.invalid/");
        let bytes = serde_json::to_vec(&copy).unwrap();
        let orig = serde_json::to_vec(&e).unwrap();
        let pin = hex::encode(Sha256::digest(&bytes));
        let pubkey = hex::encode(k.public_key().as_ref());
        assert!(parse_release(
            &bytes,
            &pin,
            &pubkey,
            "fixture",
            &STANDARD.encode(k.sign(&orig).as_ref())
        )
        .is_err());
        assert!(parse_release(
            &orig,
            &pin,
            &pubkey,
            "fixture",
            &STANDARD.encode(k.sign(&orig).as_ref())
        )
        .is_err());
        copy["origin"] = json!("http://example.invalid/");
        assert!(signed(&copy, &k).is_err());
        let mut copy = e.clone();
        copy["records"][0]["domain"] = json!("QUALIFICATION_RECORD_V1");
        assert!(signed(&copy, &k).is_err());
        let mut copy = e.clone();
        copy["records"][1]["attestation"]["signature"] = json!(STANDARD.encode([0; 64]));
        assert!(signed(&copy, &k).is_err());
        let mut copy = e.clone();
        copy["records"]
            .as_array_mut()
            .unwrap()
            .push(e["records"][0].clone());
        assert!(signed(&copy, &k).is_err());
    }
    #[test]
    fn manual_tiers_never_become_a_setup_or_reopen_grant() {
        let temp = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let root = temp.path().join("private");
        crate::local_install::private_dir(&root).unwrap();
        for id in ["26b-moe", "27b"] {
            let (e, k, mut p) = fixture_named(id);
            p.total_ram_bytes = Observation::Detected(64 << 30);
            let cat = signed(&e, &k).unwrap();
            let c = cat.candidates[0].candidate();
            assert_eq!(startup_shape(c, &p), Err(Reason::CapabilityMismatch));
            assert!(require_installed(&cat, c, &p, p.captured_at_ms).is_err());
            assert!(select(&root, cat, &p, p.captured_at_ms).is_err());
        }
    }

    #[test]
    fn startup_never_clamps_or_silently_credits_commit() {
        const G: u64 = 1 << 30;
        let (e, k, mut p) = fixture();
        let cat = signed(&e, &k).unwrap();
        let mut c = cat.candidates[0].candidate().clone();
        for (total, tokens, ok) in [
            (8 * G, 8192, false),
            (12 * G - 1, 8192, false),
            (12 * G, 8192, true),
            (16 * G - 1, 32768, false),
            (16 * G, 32768, true),
        ] {
            p.total_ram_bytes = Observation::Detected(total);
            c.memory.context_tokens = tokens;
            assert_eq!(startup_shape(&c, &p).is_ok(), ok);
        }
        c.id = "12b".into();
        c.memory.context_tokens = 8192;
        p.total_ram_bytes = Observation::Detected(15 * G);
        assert_eq!(startup_shape(&c, &p), Err(Reason::PermanentMemoryMisfit));
        p.total_ram_bytes = Observation::Detected(16 * G - 1);
        startup_shape(&c, &p).unwrap(); // tier floor rounds; context ceiling does not
        let need = available_ram_need(
            c.artifacts[0].installed_bytes,
            None,
            0,
            c.memory.kv_ram_bytes,
        )
        .unwrap();
        p.native_budget_bytes = Observation::Detected(need - 1);
        assert_eq!(startup_shape(&c, &p), Err(Reason::MemoryPressure));
        p.native_budget_bytes = Observation::Detected(need);
        startup_shape(&c, &p).unwrap();
        p.native_budget_bytes = Observation::Unknown;
        assert_eq!(startup_shape(&c, &p), Err(Reason::UnknownProbe));
    }

    #[test]
    fn trained_context_and_kv_shape_must_cover_the_grant() {
        let (e, k, _) = fixture();
        let cat = signed(&e, &k).unwrap();
        let mut c = cat.candidates[0].candidate().clone();
        let mut meta = crate::gguf_meta::GgufMeta {
            context_length: Some(8192),
            block_count: Some(1),
            head_count: Some(1),
            key_length: Some(32),
            ..Default::default()
        };
        c.memory.kv_ram_bytes = 8192 * 34 * 2;
        exact_shape(&c, &meta).unwrap();
        c.memory.kv_ram_bytes -= 1;
        assert!(exact_shape(&c, &meta).is_err());
        c.memory.kv_ram_bytes += 1;
        for trained in [None, Some(8191)] {
            meta.context_length = trained;
            assert!(exact_shape(&c, &meta).is_err());
        }
        meta.context_length = Some(8192);
        meta.block_count = None;
        assert!(exact_shape(&c, &meta).is_err());
    }

    #[test]
    fn offline_load_requires_the_exact_current_physical_pair() {
        let (e, k, p) = fixture();
        let cat = signed(&e, &k).unwrap();
        let c = cat.candidates[0].candidate();
        let now = p.captured_at_ms;
        // No network or local download grant participates in this decision.
        require_installed(&cat, c, &p, now).unwrap();
        let mut altered = c.clone();
        altered.memory.context_tokens -= 1;
        assert!(require_installed(&cat, &altered, &p, now).is_err());
        let mut altered = c.clone();
        altered.memory.kv_format = "f16".into();
        assert!(require_installed(&cat, &altered, &p, now).is_err());
        let mut other = p.clone();
        other.device_class = Observation::Detected("other-device".into());
        assert!(require_installed(&cat, c, &other, now).is_err());
        other.device_class = Observation::Unknown;
        assert!(require_installed(&cat, c, &other, now).is_err());
        assert!(require_installed(&cat, c, &p, now + 70000).is_err());
        let mut fresh = p.clone();
        fresh.captured_at_ms = cat.qualifications[0].record().expires_at_ms;
        assert!(fresh.captured_at_ms < c.expires_at_ms);
        assert!(require_installed(&cat, c, &fresh, fresh.captured_at_ms).is_err());
        let mut low = p.clone();
        low.available_ram_bytes = Observation::Detected(1);
        assert!(require_installed(&cat, c, &low, now).is_err());
    }

    #[test]
    fn exact_reservation_survives_resume_and_publish_but_never_credits_other_files() {
        let temp = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let root = temp.path().join("private");
        crate::local_install::private_dir(&root).unwrap();
        let (e, k, mut p) = fixture();
        let cat = signed(&e, &k).unwrap();
        let c = cat.candidates[0].candidate();
        let reserve = storage_reservation(c).unwrap();
        let store = root.join("model-provisioning-bundles");
        crate::local_install::private_dir(&store).unwrap();
        let id = candidate_digest(c).unwrap();
        let slot = store.join(format!("{id}.partial"));
        crate::local_install::private_dir(&slot).unwrap();
        let check = |p: &mut DeviceProbe, written: u64| {
            p.usable_storage_bytes = Observation::Detected(reserve - written);
            assert!(decisions(&root, &cat, p, p.captured_at_ms).unwrap()[0].eligible_now);
            p.usable_storage_bytes = Observation::Detected(reserve - written - 1);
            assert!(!decisions(&root, &cat, p, p.captured_at_ms).unwrap()[0].eligible_now);
        };
        check(&mut p, 0);
        let part = slot.join("chat.gguf.part");
        let journal = slot.join("chat.gguf.resume.json");
        let a = &c.artifacts[0];
        let metadata = json!({"url":format!("{}{}",cat.origin,a.catalog_path),"sha256":a.sha256,"size":a.download_bytes,"etag":"\"v1\""});
        fs::write(&journal, serde_json::to_vec(&metadata).unwrap()).unwrap();
        fs::write(&part, b"chat").unwrap();
        check(&mut p, 4);
        p.usable_storage_bytes = Observation::Detected(u64::MAX);
        assert!(reservation_probe(&root, c, &p).is_err());
        fs::write(slot.join("chat.gguf"), b"chat.gguf").unwrap();
        assert!(dl::slot_credit(&slot, &c.artifacts, false).is_err());
        fs::remove_file(slot.join("chat.gguf")).unwrap();
        p.usable_storage_bytes = Observation::Detected(reserve);
        fs::write(&part, b"oversized partial").unwrap();
        assert!(reservation_probe(&root, c, &p).is_err());
        fs::remove_file(&journal).unwrap();
        fs::remove_file(&part).unwrap();
        for a in &c.artifacts {
            fs::write(slot.join(&a.id), a.id.as_bytes()).unwrap();
        }
        let written = download_bytes(c).unwrap();
        check(&mut p, written);
        fs::rename(&slot, store.join(format!("{id}.staged"))).unwrap();
        check(&mut p, written);
        p.usable_storage_bytes = Observation::Unknown;
        assert!(!decisions(&root, &cat, &p, p.captured_at_ms).unwrap()[0].eligible_now);
        crate::local_install::private_dir(&slot).unwrap();
        assert!(reservation_probe(&root, c, &p).is_err());
    }

    #[tokio::test]
    async fn native_gate_requires_exact_live_grant_network_and_fresh_qualification() {
        let dir = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let root = dir.path().join("private");
        crate::local_install::private_dir(&root).unwrap();
        let (e, k, p) = fixture();
        let s = select(&root, signed(&e, &k).unwrap(), &p, now_ms()).unwrap();
        let b = bundle(root.clone(), s.candidate.candidate()).unwrap();
        assert_eq!(b.embedding, root.join("embed.gguf"));
        assert_eq!(b.weights, root.join("chat.gguf"));
        let mut incomplete = b.candidate.clone();
        incomplete.artifacts.remove(1);
        assert!(pair(&incomplete).is_err());
        assert!(select(&root, signed(&e, &k).unwrap(), &p, now_ms() + 70000).is_err());
        let gate = NativeTransferGate::open(&root, &s).unwrap();
        let set = |metered: bool| {
            (
                std::time::Instant::now(),
                p.clone(),
                NetworkState {
                    kind: NetworkKind::Wifi,
                    metered: Observation::Detected(metered),
                },
                0u64,
            )
        };
        *gate.latest.lock().await = Some(set(false));
        assert!(gate.chunk().await.is_err());
        gate.consent.approve_from_native(&s.policy).unwrap();
        *gate.latest.lock().await = Some(set(true));
        assert!(gate.chunk().await.is_err());
        *gate.latest.lock().await = Some(set(false));
        gate.chunk().await.unwrap();
        gate.consent.revoke().unwrap();
        assert!(gate.chunk().await.is_err());
    }
}
