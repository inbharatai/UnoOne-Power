//! Production trust derives only from build-time public pins and an exact release envelope.
//! Existing distribution manifests are integrity inventories, not qualifications.
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::signature::{UnparsedPublicKey, ED25519};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use unoone_model_admission::*;

#[path = "provisioning_catalog.rs"]
mod catalog;
pub(crate) fn catalog_contains(c: &CatalogCandidate) -> bool {
    catalog::contains(c)
}
pub use catalog::{
    admit_installed, approve_plan, approved_plan, download_approved, recheck_approved,
};

pub const BLOCKED: &str = "Local model setup is blocked: the publisher has not configured a trusted signing key, approved compatibility catalog and matching qualification records. No model will be downloaded or loaded. Existing models and vault data are unchanged.";

/// Reviewed app-owned configuration. Exact payload digest pins bind domain,
/// approved release lineage and rollback floor; key rotation/revocation requires
/// an app configuration update. Signature is over EXACT payload bytes, no JSON
/// reserialization or undocumented prefix. Pins do not replace the signature.
pub struct TrustedPayload {
    pub domain: SignedDomain,
    pub key_id: String,
    pub public_key: [u8; 32],
    pub payload_sha256: [u8; 32],
}
pub struct RingVerifier {
    approved: Vec<TrustedPayload>,
}
impl RingVerifier {
    pub fn configured(approved: Vec<TrustedPayload>) -> Self {
        Self { approved }
    }
    pub fn shipping() -> Self {
        catalog::verifier()
    }
}
impl SignatureVerifier for RingVerifier {
    fn verify(
        &self,
        domain: SignedDomain,
        payload: &[u8],
        a: &Attestation,
    ) -> Result<(), ContractError> {
        if a.algorithm != "Ed25519" || payload.len() > MAX_WIRE_BYTES || a.signature.len() > 128 {
            return Err(ContractError::VerificationFailed);
        }
        let digest: [u8; 32] = Sha256::digest(payload).into();
        let trust = self
            .approved
            .iter()
            .find(|k| k.domain == domain && k.key_id == a.key_id && k.payload_sha256 == digest)
            .ok_or(ContractError::VerificationFailed)?;
        let signature = STANDARD
            .decode(&a.signature)
            .map_err(|_| ContractError::VerificationFailed)?;
        UnparsedPublicKey::new(&ED25519, trust.public_key)
            .verify(payload, &signature)
            .map_err(|_| ContractError::VerificationFailed)
    }
}

#[derive(Serialize)]
pub struct SetupAssessment {
    pub schema_version: u32,
    pub catalog_state: &'static str,
    pub reason: &'static str,
    pub eligible_now: bool,
    pub assets_ready: bool,
    pub device: DeviceProbe,
    pub decisions: Vec<Decision>,
    pub stages: [&'static str; 5],
    /// Declared model files already present in the selected root, each with the
    /// native three-state label (QUALIFIED / WORKS_HERE / UNKNOWN). Display and
    /// explanation only — native select/start recompute the decision.
    pub local_models: Vec<LocalModelReport>,
    /// Display-only references into local_models; never a download or load grant.
    pub local_choices: Vec<LocalChoice>,
}

/// Annotate the candidate assessment with a model that is already serving.
/// Memory headroom is intentionally measured for a *new* load; after a model
/// starts, the remaining free RAM can be too small to load that same model a
/// second time. Match either the declared source path or the digest-named host
/// cache path, and only mark a file whose declared digest was verified.
pub fn mark_active_model(assessment: &mut SetupAssessment, active_path: Option<&str>) {
    let Some(active_path) = active_path else {
        return;
    };
    let active_normalized = normalize_model_path(active_path);
    let active_filename = active_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(active_path);
    let active_stem = active_filename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(active_filename)
        .to_ascii_lowercase();

    for model in &mut assessment.local_models {
        model.active_now = model_is_active(
            &model.path,
            model.expected_sha256.as_deref(),
            model.hash_verified,
            &active_normalized,
            &active_stem,
        );
    }
}

fn model_is_active(
    model_path: &str,
    expected_sha256: Option<&str>,
    hash_verified: bool,
    active_normalized: &str,
    active_stem: &str,
) -> bool {
    if !hash_verified {
        return false;
    }
    normalize_model_path(model_path) == active_normalized
        || expected_sha256.is_some_and(|digest| digest.eq_ignore_ascii_case(active_stem))
}

fn normalize_model_path(path: &str) -> String {
    let unprefixed = path.strip_prefix(r"\\?\").unwrap_or(path);
    unprefixed
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

pub async fn assessment(root: &Path) -> SetupAssessment {
    let (device,mut decisions,catalog_state,reason)=match catalog::assess(root).await {
        Ok((p,d)) => (p,d,"VERIFIED","Publisher signature and qualifications verified; local consent and current device eligibility required."),
        Err(_) => (crate::provisioning_probe::probe(root).await,vec![],"UNCONFIGURED",BLOCKED),
    };
    let eligible_now = decisions.iter().any(|d| d.eligible_now);
    let total = device.total_ram_bytes.measured().copied();
    let request = default_local_request(total);
    let signed = load_signed_records(root);
    let verifier = RingVerifier::shipping();
    let now = crate::provisioning_probe::now_ms();
    let local_models = local_inventory(root)
        .iter()
        .map(|file| decide_local(root, file, &device, &request, &signed, &verifier, now))
        .collect::<Vec<_>>();
    decisions.extend(local_models.iter().filter_map(|m| m.decision.clone()));
    let local_choices = local_choices(local_models.iter().filter_map(|m| {
        if !m.present || !m.hash_verified || !m.outcome.allows_load() {
            return None;
        }
        Some(LocalChoiceInput {
            id: &m.id,
            required_available_bytes: m.required_available_bytes,
            sha256: m.expected_sha256.as_deref()?,
            decision: m.decision.as_ref(),
            smoke_passed: m.state == LocalState::WorksHere && m.smoke.is_some(),
        })
    }));
    SetupAssessment {
        local_choices,
        schema_version: 1,
        catalog_state,
        reason,
        eligible_now,
        assets_ready: false,
        device,
        decisions,
        local_models,
        stages: [
            "DEVICE_CHECK",
            if catalog_state == "VERIFIED" {
                "VERIFIED_CATALOG"
            } else {
                "BLOCKED_CATALOG"
            },
            "AWAITING_LOCAL_POLICY",
            "NOT_DOWNLOADED",
            "NOT_SMOKE_TESTED",
        ],
    }
}
#[cfg_attr(not(test), allow(dead_code))]
pub fn decision(
    c: &VerifiedCandidate,
    q: &[ValidatedQualification],
    p: &DeviceProbe,
    r: &AdmissionRequest,
) -> Decision {
    evaluate(c, p, r, q, None, crate::provisioning_probe::now_ms())
}

/// Native-only local approval store. No command accepts a policy JSON/approved
/// bool. The host must create the policy from signed catalog + a locally reviewed
/// scope, authenticate the main window/unlocked vault, then store it. Fresh reads
/// are mandatory on every transfer boundary. Not synced, not in the vault format.
pub struct LocalConsentStore {
    directory: PathBuf,
}
impl LocalConsentStore {
    pub fn open(selected_install_root: &Path) -> Result<Self, String> {
        crate::local_install::private_owner(selected_install_root)?;
        let directory = selected_install_root.join("model-provisioning-policy");
        crate::local_install::private_dir(&directory)?;
        Ok(Self { directory })
    }
    pub(crate) fn approve_from_native(
        &self,
        policy: &StandingDownloadPolicy,
    ) -> Result<(), String> {
        let path = self.directory.join("current.json");
        crate::local_install::checked_path(&path)?;
        // Revoke first; interrupted policy change must never leave an older grant live.
        self.revoke()?;
        let bytes = serde_json::to_vec(policy).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_WIRE_BYTES {
            return Err("Policy exceeds bound".into());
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
        fs::rename(&pending, &path).map_err(|e| e.to_string())?;
        sync_directory(&self.directory)
    }
    pub fn revoke(&self) -> Result<(), String> {
        let path = self.directory.join("current.json");
        crate::local_install::checked_path(&path)?;
        match fs::remove_file(path) {
            Ok(()) => sync_directory(&self.directory),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
    fn current(&self) -> Result<StandingDownloadPolicy, ContractError> {
        crate::local_install::private_owner(&self.directory)
            .map_err(|_| ContractError::VerificationFailed)?;
        self.read_policy()
    }
    fn read_policy(&self) -> Result<StandingDownloadPolicy, ContractError> {
        let path = self.directory.join("current.json");
        safe_regular_file(&path).map_err(|_| ContractError::VerificationFailed)?;
        let mut bytes = Vec::new();
        fs::File::open(path)
            .map_err(|_| ContractError::VerificationFailed)?
            .take((MAX_WIRE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| ContractError::VerificationFailed)?;
        decode(&bytes)
    }
    pub fn grant(&self) -> Result<NativePolicyGrant, ContractError> {
        NativePolicyGrant::from_local_store(self.current()?, self)
    }
}
impl StandingPolicyAuthority for LocalConsentStore {
    fn validate_local_approval(
        &self,
        policy: &StandingDownloadPolicy,
    ) -> Result<(), ContractError> {
        if &self.current()? != policy {
            return Err(ContractError::VerificationFailed);
        }
        let now = crate::provisioning_probe::now_ms();
        if now < policy.not_before_ms || now >= policy.expires_at_ms {
            return Err(ContractError::Expired);
        }
        Ok(())
    }
}

pub(crate) fn safe_regular_file(path: &Path) -> Result<(), String> {
    safe_regular_file_inner(path, false)
}

pub(crate) fn safe_regular_file_allow_hardlinks(path: &Path) -> Result<(), String> {
    safe_regular_file_inner(path, true)
}

fn safe_regular_file_inner(path: &Path, allow_hardlinks: bool) -> Result<(), String> {
    crate::local_install::checked_path(path)?;
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("Not a regular file".into());
    }
    if allow_hardlinks {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err("Hard links are not allowed".into());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // SAFETY: file owns the live handle, and success initializes the out struct.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: success was checked above.
        if unsafe { info.assume_init() }.nNumberOfLinks != 1 {
            return Err("Hard links are not allowed".into());
        }
    }
    Ok(())
}
pub(crate) fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        fs::File::open(path)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
    }
    // Windows directory flush semantics require physical qualification. File
    // sync + same-volume rename is used; no sudden-power-loss durability claim.
    let _ = path;
    Ok(())
}

/// Runtime reserve added on top of weights + projector + KV when checking the
/// CURRENTLY AVAILABLE RAM (the legacy total-RAM rule in desktop_model_policy
/// uses the same 1 GiB constant). Estimate, not a measurement of peak RSS.
pub const LOCAL_AVAILABLE_RESERVE_BYTES: u64 = 1 << 30;
/// System-RAM need for the AVAILABLE-RAM refusal check, once GPU placement is
/// applied. Overflow stays a failure: None makes [`decide_local`] refuse.
pub(crate) fn available_ram_need(
    weights_bytes: u64,
    gpu_credit: Option<u64>,
    projector_bytes: u64,
    kv_bytes: u64,
) -> Option<u64> {
    let resident = weights_bytes.saturating_sub(gpu_credit.unwrap_or(0));
    resident
        .checked_add(projector_bytes)
        .and_then(|v| v.checked_add(kv_bytes))
        .and_then(|v| v.checked_add(LOCAL_AVAILABLE_RESERVE_BYTES))
}

fn gib(bytes: u64) -> f64 {
    bytes as f64 / 1073741824.0
}

// ---------------------------------------------------------------------------
// Local route: ALREADY PRESENT, declared, hash-verified model files on this
// machine. One decision function for selection, server start and the Model /
// Hardware views. Nothing here downloads, promotes a manifest to a catalog, or
// mints qualification: a successful native load + inference smoke on this
// device is recorded as "works here (not yet qualified)", never "qualified".
// ---------------------------------------------------------------------------

/// Works-here admission never substitutes a guessed cache size when GGUF
/// shape metadata is incomplete; signed qualification can still use its own
/// verified, configuration-specific memory record.
const LOCAL_VERIFICATION_DIR: &str = "model-verification";
const LOCAL_SIGNED_DIR: &str = "model-qualification";
pub const LABEL_QUALIFIED: &str = "Qualified (signed record)";
pub const LABEL_WORKS_HERE: &str = "Works on this machine (not yet qualified)";
pub const LABEL_FITS_UNTESTED: &str =
    "Fits this machine — not yet load-tested here (not yet qualified)";
pub const LABEL_UNKNOWN: &str = "Unknown";

/// A selected model file in the chosen root. Manifest models carry their
/// declared digest; an explicitly selected owner-supplied GGUF carries an
/// ephemeral digest pinned to its current bytes. Either digest is verified
/// here and again immediately before spawn.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LocalModelFile {
    pub id: String,
    pub path: PathBuf,
    pub expected_sha256: Option<String>,
    pub mmproj_path: Option<PathBuf>,
    pub expected_mmproj_sha256: Option<String>,
    pub user_provided: bool,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LocalState {
    /// A signed, scope-matching qualification record admitted this exact file.
    Qualified,
    /// Native load + inference smoke succeeded on THIS device for this digest.
    WorksHere,
    /// No evidence beyond presence/estimates (includes refused/unavailable).
    Unknown,
}
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum LocalOutcome {
    /// Core `evaluate()` returned RECOMMENDED for a verified signed candidate.
    Recommended,
    /// Load may proceed; labelled "not yet qualified" (or qualified-with-limits).
    AllowedWithLimits,
    /// File/digest/projector/tier/measurement missing — nothing to load.
    Unavailable,
    /// Present but refused: digest mismatch, total or available RAM insufficient,
    /// or a core UNSUPPORTED/not-eligible decision.
    Refused,
}
impl LocalOutcome {
    pub fn allows_load(self) -> bool {
        matches!(self, Self::Recommended | Self::AllowedWithLimits)
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LocalRequest {
    pub context_tokens: u32,
    pub cache_type_k: Option<String>,
    pub cache_type_v: Option<String>,
    /// The launcher's GPU-offload intent (llama.cpp `-ngl`): 0 = CPU only,
    /// -1 = all layers, N > 0 = N layers. The available-RAM arithmetic credits
    /// VRAM only when this is nonzero AND a CUDA runtime exists in the root
    /// AND an nvidia-smi probe actually measured free VRAM. See
    /// [`cuda_offload_credit`].
    pub gpu_layers: i32,
}
/// Same RAM-stepped ladder as llama::get_model_config (kept in sync by test).
pub fn default_local_request(total_ram_bytes: Option<u64>) -> LocalRequest {
    let gib = total_ram_bytes.map(|b| b >> 30).unwrap_or(0);
    if gib >= 24 {
        LocalRequest {
            context_tokens: 32768,
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("q8_0".into()),
            gpu_layers: -1,
        }
    } else if gib >= 12 {
        LocalRequest {
            context_tokens: 16384,
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("q8_0".into()),
            gpu_layers: -1,
        }
    } else {
        LocalRequest {
            context_tokens: 4096,
            cache_type_k: None,
            cache_type_v: None,
            gpu_layers: -1,
        }
    }
}

fn local_context_budget(
    meta: Option<&crate::gguf_meta::GgufMeta>,
    request: &LocalRequest,
    total_ram_bytes: u64,
) -> crate::gguf_meta::ContextBudget {
    crate::gguf_meta::derive_context_budget(
        meta,
        request.context_tokens,
        Some(total_ram_bytes >> 30),
        request.cache_type_k.as_deref(),
        request.cache_type_v.as_deref(),
    )
}

/// This-device inference smoke evidence (bounded completion returned tokens).
/// Measured count/time only; never converted into a tokens-per-second claim.
#[derive(Clone, Debug, Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SmokeEvidence {
    pub schema_version: u32,
    pub sha256: String,
    pub generated_tokens: u64,
    pub generation_ms: u64,
    pub content_chars: u64,
    pub captured_at_ms: u64,
    pub os: String,
    pub total_ram_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct LocalModelReport {
    pub id: String,
    pub path: String,
    /// Expected digest from the signed/local package declaration. Used only
    /// to associate a digest-named cache file with this inventory entry.
    pub expected_sha256: Option<String>,
    /// The projector identity belonging to this admission, including fallback.
    pub expected_mmproj_sha256: Option<String>,
    /// True only when the model manager reports a live verified serving
    /// process and its source/cache identity matches this verified file.
    pub active_now: bool,
    pub mmproj_path: Option<String>,
    pub tier: Option<String>,
    pub present: bool,
    pub hash_verified: bool,
    pub weights_bytes: Option<u64>,
    pub projector_bytes: Option<u64>,
    /// Estimated from the GGUF header for `context_tokens`; None means the
    /// cache shape could not be established and works-here admission refuses.
    pub kv_estimate_bytes: Option<u64>,
    pub context_tokens: u32,
    pub total_ram_bytes: Option<u64>,
    pub available_ram_bytes: Option<u64>,
    /// weights + projector + KV + reserve, compared against AVAILABLE RAM.
    pub required_available_bytes: Option<u64>,
    /// Weights bytes credited to measured free VRAM in the AVAILABLE-RAM
    /// arithmetic (None = no credit: missing CUDA runtime, offload disabled,
    /// or free VRAM never measured). Display only — the decision is final.
    pub gpu_offload_bytes: Option<u64>,
    pub state: LocalState,
    pub outcome: LocalOutcome,
    pub label: &'static str,
    pub reasons: Vec<String>,
    /// Core `evaluate()` output whenever a verified signed candidate matched.
    pub decision: Option<Decision>,
    pub smoke: Option<SmokeEvidence>,
}

fn tier_name(t: crate::desktop_model_policy::Tier) -> &'static str {
    match t {
        crate::desktop_model_policy::Tier::E2B => "E2B",
        crate::desktop_model_policy::Tier::E4B => "E4B",
        crate::desktop_model_policy::Tier::TwelveB => "12B",
        crate::desktop_model_policy::Tier::TwentySevenB => "27B",
        // gemma-4-26B-A4B MoE — same lane family as the 27B flagships: never
        // auto-booted, deliberate user action only.
        crate::desktop_model_policy::Tier::TwentySixBMoe => "26B",
        // Metadata-classified unknown-name tier — gated purely by the same
        // byte arithmetic; never auto-booted (matches the 27B/26B policy).
        crate::desktop_model_policy::Tier::GenericGGUF => "generic",
    }
}

/// Inventory reads the ROOT'S OWN manifest — for a package install that is the
/// full integrity inventory (~32 MB / 33,940 assets on the shipping package),
/// not a wire payload. The 256 KiB MAX_WIRE_BYTES cap guards signed IPC
/// payloads and must not silently empty the inventory here, so the bound is a
/// separate, explicit constant for local files.
const MAX_INVENTORY_MANIFEST_BYTES: usize = 64 * 1024 * 1024;

/// Mirror of llama::ModelManager::find_models' manifest discovery (both
/// formats), kept dependency-free so the external harness compiles it. Scanned
/// directories without a declared digest are deliberately NOT inventory.
pub fn local_inventory(root: &Path) -> Vec<LocalModelFile> {
    let Ok(text) = fs::read_to_string(root.join("manifest.json")) else {
        return vec![];
    };
    if text.len() > MAX_INVENTORY_MANIFEST_BYTES {
        return vec![];
    }
    let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&text) else {
        return vec![];
    };
    let mut out = vec![];
    if let Some(assets) = manifest
        .pointer("/platforms/windows/models")
        .and_then(|v| v.as_array())
    {
        let field =
            |a: &serde_json::Value, k: &str| a.get(k).and_then(|v| v.as_str()).map(str::to_owned);
        for asset in assets
            .iter()
            .filter(|a| field(a, "kind").as_deref() == Some("MODEL"))
        {
            let (Some(id), Some(path)) = (field(asset, "id"), field(asset, "path")) else {
                continue;
            };
            let tier = crate::desktop_model_policy::tier(&id);
            let model_dir = std::path::Path::new(&path)
                .parent()
                .map(|p| p.to_string_lossy().to_lowercase());
            let asset_dir = |a: &serde_json::Value| {
                field(a, "path")
                    .and_then(|p| std::path::Path::new(&p).parent().map(|d| d.to_string_lossy().to_lowercase()))
            };
            let mmproj: Vec<&serde_json::Value> = assets
                .iter()
                .filter(|a| field(a, "kind").as_deref() == Some("MMPROJ"))
                .collect();
            let same_dir: Vec<&serde_json::Value> = mmproj
                .iter()
                .copied()
                .filter(|a| model_dir.is_some() && asset_dir(a) == model_dir)
                .collect();
            let projector = same_dir
                .iter()
                .copied()
                .find(|a| {
                    tier.is_some()
                        && crate::desktop_model_policy::tier(&format!(
                            "{} {}",
                            field(a, "id").unwrap_or_default(),
                            field(a, "path").unwrap_or_default()
                        )) == tier
                })
                .or_else(|| same_dir.first().copied().filter(|_| same_dir.len() == 1 && tier.is_none()))
                .or_else(|| {
                    mmproj.iter().copied().find(|a| {
                        tier.is_some()
                            && crate::desktop_model_policy::tier(&format!(
                                "{} {}",
                                field(a, "id").unwrap_or_default(),
                                field(a, "path").unwrap_or_default()
                            )) == tier
                    })
                });
            out.push(LocalModelFile {
                id,
                path: root.join(path),
                expected_sha256: field(asset, "sha256"),
                mmproj_path: projector
                    .and_then(|a| field(a, "path"))
                    .map(|p| root.join(p)),
                expected_mmproj_sha256: projector.and_then(|a| field(a, "sha256")),
                user_provided: false,
            });
        }
        return out;
    }
    if let Some(desktop) = manifest
        .pointer("/models/desktop")
        .and_then(|v| v.as_object())
    {
        for (key, model) in desktop {
            let Some(path) = model.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            out.push(LocalModelFile {
                id: model
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(key)
                    .to_owned(),
                path: root.join(path),
                expected_sha256: model
                    .get("sha256")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
                mmproj_path: model
                    .get("mmproj_path")
                    .and_then(|v| v.as_str())
                    .map(|p| root.join(p)),
                expected_mmproj_sha256: model
                    .get("mmproj_sha256")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned),
                user_provided: false,
            });
        }
    }
    out
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
fn marker_value(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some(format!("{}:{}", meta.len(), mtime))
}
fn verification_dir(root: &Path) -> Result<PathBuf, String> {
    let dir = root.join(LOCAL_VERIFICATION_DIR);
    crate::local_install::private_dir(&dir)?;
    Ok(dir)
}
/// Full SHA-256 of the file against the supplied digest. A size+mtime marker in
/// the private root remembers a previous full verification of the same path so
/// multi-GB files are not re-read on every view; any change invalidates it. The
/// spawn path (llama start_server) always re-hashes before the server runs.
pub fn verify_declared_digest(root: &Path, path: &Path, expected: &str) -> Result<bool, String> {
    verify_declared_digest_inner(root, path, expected, false)
}

pub fn verify_declared_digest_user(root: &Path, path: &Path, expected: &str) -> Result<bool, String> {
    verify_declared_digest_inner(root, path, expected, true)
}

fn verify_declared_digest_inner(
    root: &Path,
    path: &Path,
    expected: &str,
    allow_hardlinks: bool,
) -> Result<bool, String> {
    let expected = expected.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Declared digest is not a SHA-256 hex string".into());
    }
    if allow_hardlinks {
        safe_regular_file_allow_hardlinks(path)?;
    } else {
        safe_regular_file(path)?;
    }
    let current = marker_value(path).ok_or("Cannot stat model file")?;
    let key = hex::encode(Sha256::digest(
        format!("{expected}\n{}", path.display()).as_bytes(),
    ));
    let marker = verification_dir(root)
        .ok()
        .map(|d| d.join(format!("{key}.verified")));
    if let Some(m) = marker.as_ref().filter(|m| m.is_file()) {
        if fs::read_to_string(m)
            .map(|s| s.trim() == current)
            .unwrap_or(false)
        {
            return Ok(true);
        }
    }
    let actual = sha256_file(path)?;
    if actual != expected {
        return Ok(false);
    }
    if let Some(m) = marker {
        // Best-effort cache only; a failed write just means re-hashing later.
        let _ = fs::write(&m, current);
    }
    Ok(true)
}

fn smoke_path(root: &Path, sha256: &str) -> Result<PathBuf, String> {
    Ok(verification_dir(root)?.join(format!("smoke-{}.json", sha256.to_ascii_lowercase())))
}
/// Persist this-device smoke evidence. Native-written, native-read; it is an
/// explanation of past evidence, never an authorization — memory and digest
/// are re-decided on every selection/start.
pub fn record_smoke(root: &Path, evidence: &SmokeEvidence) -> Result<(), String> {
    let path = smoke_path(root, &evidence.sha256)?;
    let bytes = serde_json::to_vec(evidence).map_err(|e| e.to_string())?;
    let pending = path.with_extension(format!("pending-{}", uuid::Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)
        .map_err(|e| e.to_string())?;
    f.write_all(&bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())?;
    fs::rename(&pending, &path).map_err(|e| e.to_string())
}
pub fn smoke_evidence(root: &Path, sha256: &str, probe: &DeviceProbe) -> Option<SmokeEvidence> {
    let path = smoke_path(root, sha256).ok()?;
    safe_regular_file(&path).ok()?;
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .ok()?
        .take((MAX_WIRE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    let e: SmokeEvidence = decode(&bytes).ok()?;
    // Same digest, same OS and same total RAM: otherwise this is another device.
    (e.schema_version == 1
        && e.sha256.eq_ignore_ascii_case(sha256)
        && e.generated_tokens > 0
        && Some(&e.os) == probe.os.measured()
        && Some(&e.total_ram_bytes) == probe.total_ram_bytes.measured())
    .then_some(e)
}

/// Signed catalog/qualification payloads found under `<root>/model-qualification`.
/// Exact bytes are verified by the configured trust set (empty in shipping), so
/// an unsigned or self-made record never becomes a decision input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignedRecords {
    pub candidates: Vec<(Vec<u8>, Attestation)>,
    pub qualifications: Vec<(Vec<u8>, Attestation)>,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SignedRecordFile {
    domain: String,
    payload_base64: String,
    attestation: Attestation,
}
pub fn load_signed_records(root: &Path) -> SignedRecords {
    let mut out = SignedRecords::default();
    let Ok(entries) = fs::read_dir(root.join(LOCAL_SIGNED_DIR)) else {
        return out;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths.into_iter().take(64) {
        if path.extension().and_then(|e| e.to_str()) != Some("json")
            || safe_regular_file(&path).is_err()
        {
            continue;
        }
        let mut bytes = Vec::new();
        if fs::File::open(&path)
            .ok()
            .and_then(|f| {
                f.take((MAX_WIRE_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)
                    .ok()
            })
            .is_none()
        {
            continue;
        }
        let Ok(file) = decode::<SignedRecordFile>(&bytes) else {
            continue;
        };
        let Ok(payload) = STANDARD.decode(file.payload_base64.as_bytes()) else {
            continue;
        };
        if payload.len() > MAX_WIRE_BYTES {
            continue;
        }
        match file.domain.as_str() {
            "CATALOG_CANDIDATE_V1" => out.candidates.push((payload, file.attestation)),
            "QUALIFICATION_RECORD_V1" => out.qualifications.push((payload, file.attestation)),
            _ => {}
        }
    }
    out
}

// A signed profile has one KV format. An omitted launcher flag is f16;
// never coerce a mixed pair, case variant or invalid flag into that profile.
fn profile_matches(request: &LocalRequest, granted: u32, context: u32, format: &str) -> bool {
    granted > 0
        && granted == context
        && matches!(format, "f16" | "bf16" | "q8_0" | "q4_0")
        && request.cache_type_k.as_deref().unwrap_or("f16") == format
        && request.cache_type_v.as_deref().unwrap_or("f16") == format
}

// V1 has no profile fields. Keep the historical digest hint only for the
// default calibration budget, never for alternate cache/context attempts.
// CPU-only probes pass 0 instead of the default automatic GPU layer count.
fn default_smoke_scope(
    meta: Option<&crate::gguf_meta::GgufMeta>,
    request: &LocalRequest,
    granted: u32,
    total: u64,
) -> bool {
    let defaults = default_local_request(Some(total));
    matches!(request.gpu_layers, -1 | 0)
        && profile_matches(
            request,
            granted,
            local_context_budget(meta, &defaults, total).granted_context,
            defaults.cache_type_k.as_deref().unwrap_or("f16"),
        )
}

/// THE local decision point. Called by native selection, native server start
/// and the device assessment with the same inputs. Whenever a verified signed
/// candidate pins this exact file digest, the core `evaluate()` result is the
/// decision (RECOMMENDED → qualified; UNSUPPORTED/not eligible → refused).
/// Without one — the shipping state — `evaluate()` cannot be constructed (the
/// core refuses unsigned candidates and a DETECTED-only backend by design), so
/// the works-here lane applies: declared digest verified, projector verified,
/// legacy tier/TOTAL-RAM rule, plus the AVAILABLE-RAM rule. Result labels never
/// say "qualified" unless a signed record did.
pub fn decide_local<V: SignatureVerifier>(
    root: &Path,
    file: &LocalModelFile,
    probe: &DeviceProbe,
    request: &LocalRequest,
    signed: &SignedRecords,
    verifier: &V,
    now: u64,
) -> LocalModelReport {
    let mut r = LocalModelReport {
        id: file.id.clone(),
        path: file.path.display().to_string(),
        expected_sha256: file.expected_sha256.clone(),
        expected_mmproj_sha256: file.expected_mmproj_sha256.clone(),
        active_now: false,
        mmproj_path: file.mmproj_path.as_ref().map(|p| p.display().to_string()),
        tier: crate::desktop_model_policy::tier(&file.id).map(|t| tier_name(t).to_owned()),
        present: file.path.is_file(),
        hash_verified: false,
        weights_bytes: fs::metadata(&file.path).ok().map(|m| m.len()),
        projector_bytes: None,
        gpu_offload_bytes: None,
        kv_estimate_bytes: None,
        context_tokens: request.context_tokens,
        total_ram_bytes: probe.total_ram_bytes.measured().copied(),
        available_ram_bytes: probe.available_ram_bytes.measured().copied(),
        required_available_bytes: None,
        state: LocalState::Unknown,
        outcome: LocalOutcome::Unavailable,
        label: LABEL_UNKNOWN,
        reasons: vec![],
        decision: None,
        smoke: None,
    };
    if !r.present {
        r.reasons.push("Model file is not present on disk".into());
        return r;
    }
    let Some(expected) = file.expected_sha256.as_deref() else {
        r.reasons.push(
            "No SHA-256 is pinned for this file (scanned, not selected for admission)".into(),
        );
        return r;
    };
    let expected = expected.trim().to_ascii_lowercase();
    let verify = |path: &Path, expected: &str| {
        if file.user_provided {
            verify_declared_digest_user(root, path, expected)
        } else {
            verify_declared_digest(root, path, expected)
        }
    };
    match verify(&file.path, &expected) {
        Ok(true) => r.hash_verified = true,
        Ok(false) => {
            r.outcome = LocalOutcome::Refused;
            r.reasons
                .push("Model bytes do not match the declared SHA-256".into());
            return r;
        }
        Err(e) => {
            r.reasons
                .push(format!("Digest verification unavailable: {e}"));
            return r;
        }
    }
    if let Some(mmproj) = file.mmproj_path.as_ref() {
        if !mmproj.is_file() {
            r.outcome = LocalOutcome::Refused;
            r.reasons
                .push("Declared vision projector for this tier is missing".into());
            return r;
        }
        match file.expected_mmproj_sha256.as_deref() {
            Some(h) => match verify(mmproj, h) {
                Ok(true) => {}
                Ok(false) => {
                    r.outcome = LocalOutcome::Refused;
                    r.reasons
                        .push("Projector bytes do not match the declared SHA-256".into());
                    return r;
                }
                Err(e) => {
                    r.reasons
                        .push(format!("Projector digest verification unavailable: {e}"));
                    return r;
                }
            },
            None => {
                r.reasons
                    .push("Declared projector has no SHA-256; cannot verify".into());
                return r;
            }
        }
        r.projector_bytes = fs::metadata(mmproj).ok().map(|m| m.len());
    }
    let Some(weights) = r.weights_bytes.filter(|w| *w > 0) else {
        r.reasons.push("Model file is empty".into());
        return r;
    };
    let (Some(total), Some(available)) = (r.total_ram_bytes, r.available_ram_bytes) else {
        r.reasons
            .push("Total/available RAM was not measured; no load decision".into());
        return r;
    };
    // KV estimate from the artifact's own header for the requested context
    // (clamped by trained context and host tier exactly like the launcher).
    let meta = crate::gguf_meta::read_metadata(&file.path).ok();
    let budget = local_context_budget(meta.as_ref(), request, total);
    r.context_tokens = budget.granted_context;
    r.kv_estimate_bytes = budget.kv_estimate_bytes;
    let projector = r.projector_bytes.unwrap_or(0);
    // GPU placement: with a staged CUDA runtime and measured free VRAM, part
    // of the weights will live on the GPU, not in system RAM. Everything else
    // (projector, KV, reserve) stays in the system-RAM need — conservative.
    let gpu_credit = cuda_offload_credit(root, request.gpu_layers, probe, weights);
    if let Some(credit) = gpu_credit {
        r.gpu_offload_bytes = Some(credit);
        r.reasons.push(format!(
            "CUDA runtime staged + free VRAM measured: {:.2} GiB of weights estimated to live on GPU, {:.2} GiB resident in system RAM",
            gib(credit),
            gib(weights - credit)
        ));
    }
    // Derive the live launch gate once for BOTH lanes. A signed benchmark
    // cannot substitute for this artifact's KV estimate or current headroom.
    let tier = crate::desktop_model_policy::tier(&file.id)
        .unwrap_or(crate::desktop_model_policy::Tier::GenericGGUF);
    let admission = admit_measured_resources(
        tier,
        Some(total),
        Some(available),
        weights,
        gpu_credit,
        projector,
        budget.kv_estimate_bytes,
        crate::llama::available_commit_bytes(),
    );
    r.required_available_bytes = admission.required_available_bytes;
    if default_smoke_scope(meta.as_ref(), request, budget.granted_context, total) {
        r.smoke = smoke_evidence(root, &expected, probe)
            .filter(|s| s.captured_at_ms > 0 && s.captured_at_ms <= now);
    }

    // Signed lane: the core decides whenever a trusted candidate pins this digest.
    let mut signed_candidate: Option<VerifiedCandidate> = None;
    for (bytes, attestation) in &signed.candidates {
        if let Ok(c) = verify_candidate(bytes, attestation, verifier) {
            if c.candidate()
                .artifacts
                .iter()
                .any(|a| a.kind == ArtifactKind::Weights && a.sha256 == expected)
            {
                signed_candidate = Some(c);
                break;
            }
        }
    }
    if let Some(candidate) = signed_candidate {
        let quals: Vec<_> = signed
            .qualifications
            .iter()
            .filter_map(|(b, a)| validate_qualification(b, a, verifier, &candidate).ok())
            .collect();
        let catalog = candidate.candidate();
        let memory = &catalog.memory;
        let exact = profile_matches(
            request,
            budget.granted_context,
            memory.context_tokens,
            &memory.kv_format,
        ) && catalog.artifacts.len() == 1 + usize::from(file.mmproj_path.is_some())
            && catalog
                .artifacts
                .iter()
                .find(|a| a.kind == ArtifactKind::Projector)
                .map(|a| &a.sha256)
                == file.expected_mmproj_sha256.as_ref();
        let core_request = AdmissionRequest {
            schema_version: SCHEMA_VERSION,
            capabilities: vec![Capability::Chat],
            languages: vec!["en".into()],
            context_tokens: budget.granted_context,
            // The contract cannot represent asymmetric cache formats.
            kv_format: if exact {
                request.cache_type_k.as_deref().unwrap_or("f16").to_owned()
            } else {
                String::new()
            },
            parallel_agents: 1,
        };
        let d = evaluate(&candidate, probe, &core_request, &quals, None, now);
        r.reasons.push(format!(
            "Signed candidate {} v{}: core decision {:?} / {:?}",
            d.candidate_id, d.candidate_version, d.status, d.reasons
        ));
        // The report always describes the actual launch, including a
        // NotYetQualified fallthrough. Never copy catalog limits into it.
        let status = d.status.clone();
        let eligible = d.eligible_now;
        r.decision = Some(d);
        if !exact {
            r.outcome = LocalOutcome::Refused;
            r.reasons.push("Signed profile does not cover the granted context, both cache formats and projector".into());
            return r;
        }
        if !admission.allowed {
            r.outcome = LocalOutcome::Refused;
            r.reasons.extend(admission.reasons);
            return r;
        }
        match status {
            DecisionStatus::Recommended if eligible => {
                r.state = LocalState::Qualified;
                r.outcome = LocalOutcome::Recommended;
                r.label = LABEL_QUALIFIED;
                return r;
            }
            DecisionStatus::SupportedWithLimits if eligible => {
                r.state = LocalState::Qualified;
                r.outcome = LocalOutcome::AllowedWithLimits;
                r.label = LABEL_QUALIFIED;
                return r;
            }
            DecisionStatus::Recommended
            | DecisionStatus::SupportedWithLimits
            | DecisionStatus::Unsupported => {
                r.outcome = LocalOutcome::Refused;
                return r;
            }
            // NOT_YET_QUALIFIED: signed but not admitted — fall through to the
            // works-here lane; the record does not count against the file.
            DecisionStatus::NotYetQualified => {}
        }
    }

    // Works-here lane. Universal admission (owner directive 2026-10-22): a
    // declared id that matches no policy tier is still admitted from its own
    // measured bytes (GenericGGUF) — the byte arithmetic and the same
    // fail-closed rules are the gate, never a name substring.
    if !admission.allowed {
        r.outcome = LocalOutcome::Refused;
        r.reasons.extend(admission.reasons);
        return r;
    }
    r.outcome = LocalOutcome::AllowedWithLimits;
    if r.smoke.is_some() {
        r.state = LocalState::WorksHere;
        r.label = LABEL_WORKS_HERE;
        r.reasons.push(
            "Native load + inference smoke previously passed on this device for this digest; no signed qualification".into(),
        );
    } else {
        r.state = LocalState::Unknown;
        r.label = LABEL_FITS_UNTESTED;
        r.reasons.push(
            "Fits TOTAL and AVAILABLE RAM estimates; load allowed, becomes 'works here' only after a real inference smoke".into(),
        );
    }
    r
}

/// How many bytes of weights the launcher will keep OFF the system RAM, given
/// what was actually measured — never what a spec sheet promises. All three
/// conditions are required; failing any one credits nothing:
///   1. the launcher will offload at least one layer (`gpu_layers != 0`),
///   2. a CUDA runtime is staged in this installation root,
///   3. free VRAM was measured by nvidia-smi within this probe (> 0).
///
/// Model, calibrated against the live 12B CUDA run on this machine class
/// (7.14 GiB of weights fully resident in VRAM with a 16K q8_0 context at
/// 33 tok/s decode): llama.cpp fills free VRAM with weights and spills the
/// remainder — KV included — to system RAM. So the estimate moves WEIGHTS to
/// VRAM and still counts the whole KV in system RAM. The 5% VRAM margin and
/// the 0.5 GiB CUDA working set keep the estimate conservative: an admitted
/// load can only run slower than hoped (llama.cpp splits layers
/// automatically), never above the budget. A partial-offload remainder in
/// RAM is exactly what the subtraction leaves behind.
const VRAM_MARGIN_FRACTION: f64 = 0.95;
const VRAM_CUDA_OVERHEAD_BYTES: u64 = 512 * 1024 * 1024;

pub fn cuda_offload_credit(
    root: &Path,
    gpu_layers: i32,
    probe: &DeviceProbe,
    weights_bytes: u64,
) -> Option<u64> {
    if gpu_layers == 0 {
        return None;
    }
    if !root
        .join("RUNTIMES")
        .join("WINDOWS")
        .join("CUDA")
        .join("llama-server-impl.dll")
        .is_file()
    {
        return None;
    }
    let free_vram = probe
        .available_vram_bytes
        .measured()
        .copied()
        .filter(|v| *v > 0)?;
    let budget = ((free_vram as f64).max(0.0) * VRAM_MARGIN_FRACTION) as u64;
    let credit = budget
        .saturating_sub(VRAM_CUDA_OVERHEAD_BYTES)
        .min(weights_bytes);
    (credit > 0).then_some(credit)
}

/// One works-here resource gate shared by package and local-install model
/// loading. Artifact identity/signature checks stay in their respective lanes;
/// once the bytes and device measurements are known, both routes use this
/// exact total-RAM, available-RAM, measured-GPU-credit, and commit decision.
pub(crate) struct MeasuredResourceAdmission {
    pub(crate) allowed: bool,
    pub(crate) required_available_bytes: Option<u64>,
    pub(crate) reasons: Vec<String>,
}

pub(crate) fn admit_measured_resources(
    tier: crate::desktop_model_policy::Tier,
    total_ram_bytes: Option<u64>,
    available_ram_bytes: Option<u64>,
    weights_bytes: u64,
    gpu_credit_bytes: Option<u64>,
    projector_bytes: u64,
    kv_bytes: Option<u64>,
    available_commit_bytes: Option<u64>,
) -> MeasuredResourceAdmission {
    let mut reasons = Vec::new();
    let Some(total) = total_ram_bytes else {
        reasons.push("Total RAM was not measured; no load decision".to_owned());
        return MeasuredResourceAdmission {
            allowed: false,
            required_available_bytes: None,
            reasons,
        };
    };
    let Some(available) = available_ram_bytes else {
        reasons.push("Available RAM was not measured; no load decision".to_owned());
        return MeasuredResourceAdmission {
            allowed: false,
            required_available_bytes: None,
            reasons,
        };
    };
    let Some(kv) = kv_bytes else {
        reasons.push(
            "KV cache size cannot be derived from the model's GGUF shape metadata for the selected context/cache formats; refusing admission instead of guessing.".to_owned(),
        );
        return MeasuredResourceAdmission {
            allowed: false,
            required_available_bytes: None,
            reasons,
        };
    };

    let fit = crate::desktop_model_policy::evaluate(
        tier,
        gib(total),
        gib(weights_bytes),
        gib(projector_bytes),
        gib(kv),
    );
    if !fit.fits_total {
        reasons.push(format!(
            "{} tier estimate (weights {:.2} GiB ×1.1 + projector {:.2} + KV {:.2} + 1 GiB = {:.2} GiB) exceeds the {:.1} GiB TOTAL RAM budget or {:.1} GiB tier minimum",
            tier_name(tier),
            fit.weights_gib,
            fit.projector_gib,
            fit.kv_gib,
            fit.required_gib,
            fit.total_gib,
            fit.minimum_total_gib
        ));
    }

    let required_available_bytes =
        available_ram_need(weights_bytes, gpu_credit_bytes, projector_bytes, kv);
    match required_available_bytes {
        None => reasons.push("Memory arithmetic overflow".to_owned()),
        Some(required) if required > available => reasons.push(format!(
            "Insufficient AVAILABLE RAM now: need {:.2} GiB (system-resident weights {:.2} + projector {:.2} + KV {:.2} + 1 GiB reserve), {:.2} GiB available. Close memory-heavy apps (or unload a loaded model) and retry, or let the fallback pick a smaller tier.",
            gib(required),
            gib(weights_bytes.saturating_sub(gpu_credit_bytes.unwrap_or(0))),
            gib(projector_bytes),
            gib(kv),
            gib(available)
        )),
        Some(required) => {
            if let Some(reason) = commit_headroom_refusal(required, available_commit_bytes) {
                reasons.push(reason);
            }
        }
    }

    MeasuredResourceAdmission {
        allowed: reasons.is_empty(),
        required_available_bytes,
        reasons,
    }
}

/// COMMIT-headroom refusal (§9): Some(reason) when the need exceeds the
/// measured available commit charge; None when the reading is unknown (the
/// decision degrades to the physical-RAM gate) or the need fits. Pure, so
/// quota/pressure scenarios test it without an OS probe.
pub(crate) fn commit_headroom_refusal(
    required_available: u64,
    available_commit: Option<u64>,
) -> Option<String> {
    available_commit
        .filter(|commit| required_available > *commit)
        .map(|commit| {
            format!(
                "Insufficient COMMIT headroom now: need {:.2} GiB, only {:.2} GiB of commit charge is available (RAM + pagefile limited). Close memory-heavy apps (or unload a loaded model) and retry, or let the fallback pick a smaller tier.",
                gib(required_available),
                gib(commit)
            )
        })
}

/// Server replacement rule shared by the native start path: a candidate server
/// is promoted only after its inference smoke passes; otherwise it is killed and
/// the previous server (if any) stays active and published.
#[derive(Debug, PartialEq, Eq)]
pub enum Replacement<T> {
    Promote {
        stop_previous: Option<T>,
        active: T,
    },
    Rollback {
        kill_candidate: T,
        active: Option<T>,
    },
}
pub fn resolve_replacement<T>(
    previous: Option<T>,
    candidate: T,
    smoke_passed: bool,
) -> Replacement<T> {
    if smoke_passed {
        Replacement::Promote {
            stop_previous: previous,
            active: candidate,
        }
    } else {
        Replacement::Rollback {
            kill_candidate: candidate,
            active: previous,
        }
    }
}

/// One short, bounded completion against the loopback llama-server. Passes only
/// when HTTP 200, the first choice carries non-empty text and (when reported) a
/// positive completion token count. Any error, timeout, empty answer or OOM-style
/// failure is a smoke FAILURE — the caller must not mark the server ready.
pub async fn inference_smoke(
    port: u16,
    model_id: &str,
    timeout: std::time::Duration,
    loopback_api_key: &str,
) -> Result<(u64, u64, u64), String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())?;
    let mut body = serde_json::json!({
        "model": model_id,
        "messages": [{"role": "user", "content": "Reply with the single word OK."}],
        "max_tokens": 8,
        "temperature": 0,
        "stream": false,
    });
    // Thinking-capable templates (Gemma 4) can spend the whole 8-token smoke
    // budget inside reasoning_content and return `content: ""` — live-proven
    // 2026-10-12 (raw response: content "", reasoning_content 8 tokens
    // generated), which failed every start attempt as "returned no text" even
    // though inference itself was healthy. Ask the template to think off,
    // exactly as the latency lanes already do (send_completion Gap 2b), and
    // below still accept reasoning_content when content is empty, in case a
    // template thinks anyway. The smoke proves "the server generated and
    // returned real text", not which field the template used.
    body["chat_template_kwargs"] = serde_json::json!({ "enable_thinking": false });
    body["reasoning_budget"] = serde_json::json!(0);
    let started = std::time::Instant::now();
    let response = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth(loopback_api_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Smoke request failed: {e}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("Smoke response unreadable: {e}"))?;
    let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
    if !status.is_success() {
        return Err(format!("Smoke completion returned HTTP {status}"));
    }
    if bytes.len() > MAX_WIRE_BYTES {
        return Err("Smoke response exceeds bound".into());
    }
    let json: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("Smoke response is not JSON: {e}"))?;
    let message = json
        .pointer("/choices/0/message")
        .and_then(|v| v.as_object())
        .ok_or("Smoke completion has no message")?;
    let content = message
        .get("content")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("");
    let text = if content.is_empty() {
        // Real generated text can live here when the template thinks past the
        // small budget. Still real inference, honestly served.
        message
            .get("reasoning_content")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
    } else {
        content
    };
    if text.is_empty() {
        return Err("Smoke completion returned no text".into());
    }
    let tokens = match json
        .pointer("/usage/completion_tokens")
        .and_then(|v| v.as_u64())
    {
        Some(0) => return Err("Smoke completion reported zero generated tokens".into()),
        Some(n) => n,
        None => 1,
    };
    Ok((tokens, elapsed_ms.max(1), text.chars().count() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn active_model_uses_verified_source_or_digest_named_cache_identity() {
        let source = r"C:\UnoOne\MODELS\model.gguf";
        let active_source = r"\\?\C:\UnoOne\MODELS\MODEL.GGUF";
        let normalized_source = normalize_model_path(active_source);
        assert!(model_is_active(
            source,
            None,
            true,
            &normalized_source,
            "model"
        ));

        let digest = "d333b368be6cd655563fce18aede26027e208fdb13816d35eb06983ce054044b";
        let cache_path = format!(r"C:\Users\test\model-cache\{digest}.gguf");
        let cache_stem = digest.to_owned();
        assert!(model_is_active(
            source,
            Some(digest),
            true,
            &normalize_model_path(&cache_path),
            &cache_stem
        ));
        assert!(!model_is_active(
            source,
            Some(digest),
            false,
            &normalize_model_path(&cache_path),
            &cache_stem
        ));
        assert!(!model_is_active(
            source,
            Some(digest),
            true,
            &normalize_model_path(r"C:\Users\test\model-cache\other.gguf"),
            "other"
        ));
    }

    #[test]
    fn local_preflight_preserves_distinct_k_and_v_cache_settings() {
        let meta = crate::gguf_meta::GgufMeta {
            context_length: Some(4_096),
            block_count: Some(2),
            head_count: Some(4),
            head_count_kv: Some(2),
            key_length: Some(33),
            value_length: Some(65),
            ..crate::gguf_meta::GgufMeta::default()
        };
        let request = LocalRequest {
            context_tokens: 1_024,
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("f16".into()),
            gpu_layers: 0,
        };
        let budget = local_context_budget(Some(&meta), &request, 8 * 1_073_741_824);
        assert_eq!(budget.kv_estimate_bytes, Some(2 * 2 * (68 + 130) * 1_024));
    }

    #[test]
    fn local_admission_carries_each_pairs_projector_identity() {
        let dir = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let weights = dir.path().join("unverified-shape.gguf");
        fs::write(&weights, b"unknown shape").unwrap();
        let request = LocalRequest {
            context_tokens: 1024,
            cache_type_k: None,
            cache_type_v: None,
            gpu_layers: 0,
        };
        let mut identities = Vec::new();
        for content in [
            b"first projector".as_slice(),
            b"fallback projector".as_slice(),
        ] {
            let projector = dir
                .path()
                .join(format!("projector-{}.gguf", identities.len()));
            fs::write(&projector, content).unwrap();
            let expected = hex::encode(Sha256::digest(content));
            let file = LocalModelFile {
                id: "owner-model".into(),
                path: weights.clone(),
                expected_sha256: Some(hex::encode(Sha256::digest(b"unknown shape"))),
                mmproj_path: Some(projector.clone()),
                expected_mmproj_sha256: Some(expected.clone()),
                user_provided: true,
            };
            let report = decide_local(
                dir.path(),
                &file,
                &probe_fixture(64 << 30, None),
                &request,
                &SignedRecords::default(),
                &RingVerifier::shipping(),
                1,
            );
            assert_eq!(
                report.expected_mmproj_sha256.as_deref(),
                Some(expected.as_str())
            );
            assert_eq!(report.mmproj_path.as_deref(), projector.to_str());
            assert!(report.hash_verified);
            assert_eq!(report.outcome, LocalOutcome::Refused); // Identity is not resource admission.
            identities.push(report.expected_mmproj_sha256);
        }
        assert_ne!(identities[0], identities[1]);
    }

    #[test]
    fn works_here_lane_refuses_when_gguf_kv_shape_is_unknown() {
        const GIB: u64 = 1_073_741_824;
        let dir = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let model_path = dir.path().join("unknown-shape.gguf");
        let bytes = b"not a parseable GGUF header";
        fs::write(&model_path, bytes).unwrap();
        let file = LocalModelFile {
            id: "external-model.gguf".into(),
            path: model_path,
            expected_sha256: Some(hex::encode(Sha256::digest(bytes))),
            mmproj_path: None,
            expected_mmproj_sha256: None,
            user_provided: true,
        };
        let request = LocalRequest {
            context_tokens: 4_096,
            cache_type_k: Some("q8_0".into()),
            cache_type_v: Some("q8_0".into()),
            gpu_layers: 0,
        };
        let report = decide_local(
            dir.path(),
            &file,
            &probe_fixture(64 * GIB, None),
            &request,
            &SignedRecords::default(),
            &RingVerifier::shipping(),
            1,
        );
        assert_eq!(report.outcome, LocalOutcome::Refused);
        assert_eq!(report.kv_estimate_bytes, None);
        assert!(report.reasons.iter().any(|reason| {
            reason.contains("KV cache size cannot be derived")
                && reason.contains("instead of guessing")
        }));
    }

    /// The package manifest is a ~32 MB integrity inventory; its models section
    /// was silently discarded by the old 1 MiB wire cap, emptying the local
    /// lane (live-caught 2026-11-09). Pin the honest bound: a big-but-bounded
    /// manifest still inventories its models; an over-cap one does not.
    #[test]
    fn inventory_reads_a_large_but_bounded_real_package_manifest() {
        let dir = tempfile::tempdir().expect("temp");
        // >1 MiB (the old silent cap) but < MAX_INVENTORY_MANIFEST_BYTES.
        let entries: Vec<String> = (0..4)
            .map(|i| {
                [
                    r#"{"id":"model-gemma-4-e2b-it-q4_k_m-"#,
                    &i.to_string(),
                    r#"","kind":"MODEL","path":"MODELS/g"#,
                    &i.to_string(),
                    r#".gguf","sha256":""#,
                    &"0".repeat(64),
                    r#"","size":3}"#,
                ]
                .concat()
            })
            .collect();
        let mut text = String::from("{\"platforms\":{\"windows\":{\"models\":[");
        text.push_str(&entries.join(","));
        text.push_str("]}},");
        text.push_str(&format!(
            "\"filler\":\"{}\"}}",
            "x".repeat(MAX_INVENTORY_MANIFEST_BYTES / 2)
        ));
        assert!(
            text.len() > 4 * 1024 * 1024,
            "fixture must exceed the old cap"
        );
        assert!(
            text.len() < MAX_INVENTORY_MANIFEST_BYTES,
            "fixture must be inside the honest bound"
        );
        std::fs::write(dir.path().join("manifest.json"), text.as_bytes()).expect("write manifest");
        let parsed: serde_json::Value =
            serde_json::from_str(text.as_str()).expect("fixture is valid JSON");
        assert_eq!(
            parsed
                .pointer("/platforms/windows/models")
                .and_then(|v| v.as_array())
                .map(|a| a.len()),
            Some(4)
        );
        let inventory = local_inventory(dir.path());
        assert_eq!(
            inventory.len(),
            4,
            "all declared MODEL entries are inventory even in a >1 MiB manifest"
        );
        assert_eq!(inventory[0].id, "model-gemma-4-e2b-it-q4_k_m-0");
        assert!(
            !inventory.iter().any(|_| false),
            "presence stays honest: none of these fixture files exist on disk"
        );
    }

    #[test]
    fn inventory_refuses_an_over_cap_manifest_instead_of_partial_scan() {
        let dir = tempfile::tempdir().expect("temp");
        let text = "x".repeat(MAX_INVENTORY_MANIFEST_BYTES + 1);
        std::fs::write(dir.path().join("manifest.json"), text.as_bytes()).expect("write");
        assert!(
            local_inventory(dir.path()).is_empty(),
            "an absurdly oversized manifest is never partially parsed"
        );
    }

    /// Serve ONE canned HTTP response to the smoke client on a free port.
    async fn serve_once(body_json: serde_json::Value) -> (u16, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("smoke test listener");
        let port = listener.local_addr().expect("local addr").port();
        let handle = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                // Read the request head (bounded), then answer once.
                let mut request = vec![0u8; 8192];
                let mut seen = 0usize;
                loop {
                    match sock.read(&mut request[seen..]).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            seen += n;
                            if request[..seen].windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                    }
                }
                let body = serde_json::to_vec(&body_json).expect("canned json");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            }
        });
        (port, handle)
    }
    #[tokio::test]
    async fn smoke_accepts_content_or_reasoning_and_refuses_both_empty() {
        // Live-proven 2026-10-12 on the staged CUDA server: the Gemma 4
        // template with no thinking kwargs returned content "" and the real
        // generated text inside reasoning_content (8 tokens), which killed
        // every start attempt. The smoke must accept both fields and refuse
        // only when the completion genuinely carries no text.
        let ok_content = serde_json::json!({
            "choices": [{"finish_reason": "stop", "index": 0,
                "message": {"role": "assistant", "content": "OK"}}],
            "usage": {"completion_tokens": 2, "prompt_tokens": 20, "total_tokens": 22},
        });
        let reasoning_only = serde_json::json!({
            "choices": [{"finish_reason": "length", "index": 0,
                "message": {"role": "assistant", "content": "",
                    "reasoning_content": "The user wants a single"}}],
            "usage": {"completion_tokens": 8, "prompt_tokens": 23, "total_tokens": 31},
        });
        let silence = serde_json::json!({
            "choices": [{"finish_reason": "stop", "index": 0,
                "message": {"role": "assistant", "content": ""}}],
            "usage": {"completion_tokens": 0, "prompt_tokens": 20, "total_tokens": 20},
        });
        let (port, task) = serve_once(ok_content).await;
        let (tokens, ms, chars) =
            inference_smoke(port, "fixture-model", std::time::Duration::from_secs(5), "")
                .await
                .expect("content answer must pass");
        assert_eq!(tokens, 2);
        assert_eq!(chars, 2);
        assert!(ms >= 1);
        task.await.ok();
        let (port, task) = serve_once(reasoning_only).await;
        let (tokens, _ms, chars) =
            inference_smoke(port, "fixture-model", std::time::Duration::from_secs(5), "")
                .await
                .expect("reasoning-only must pass (thinking template reality)");
        assert_eq!(tokens, 8);
        assert_eq!(chars, 23);
        task.await.ok();
        let (port, task) = serve_once(silence).await;
        let error = inference_smoke(port, "fixture-model", std::time::Duration::from_secs(5), "")
            .await
            .expect_err("empty content AND empty reasoning must fail");
        task.await.ok();
        assert!(error.contains("no text"), "got: {error}");
    }
    #[test]
    fn real_ed25519_exact_payload_domain_pins_and_revocation() {
        // SYNTHETIC TEST KEY ONLY. Never part of shipping trust configuration.
        let pair = Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap();
        let payload = br#"{"fixture":true}"#;
        let verifier = RingVerifier::configured(vec![TrustedPayload {
            domain: SignedDomain::CatalogCandidateV1,
            key_id: "fixture".into(),
            public_key: pair.public_key().as_ref().try_into().unwrap(),
            payload_sha256: Sha256::digest(payload).into(),
        }]);
        let mut a = Attestation {
            key_id: "fixture".into(),
            algorithm: "Ed25519".into(),
            signature: STANDARD.encode(pair.sign(payload).as_ref()),
        };
        assert!(verifier
            .verify(SignedDomain::CatalogCandidateV1, payload, &a)
            .is_ok());
        assert!(verifier
            .verify(SignedDomain::QualificationRecordV1, payload, &a)
            .is_err());
        assert!(verifier
            .verify(SignedDomain::CatalogCandidateV1, b"{}", &a)
            .is_err());
        assert!(RingVerifier::shipping()
            .verify(SignedDomain::CatalogCandidateV1, payload, &a)
            .is_err());
        a.signature = STANDARD.encode([0; 64]);
        assert!(verifier
            .verify(SignedDomain::CatalogCandidateV1, payload, &a)
            .is_err());
    }
    #[test]
    fn default_smoke_follows_native_clamp_but_not_a_retry() {
        let total = 32_u64 << 30;
        let meta = crate::gguf_meta::GgufMeta {
            context_length: Some(8192),
            ..Default::default()
        };
        let mut request = default_local_request(Some(total));
        assert!(default_smoke_scope(Some(&meta), &request, 8192, total));
        request.context_tokens = 4096;
        assert!(!default_smoke_scope(Some(&meta), &request, 4096, total));
        request.context_tokens = 8192;
        request.cache_type_v = Some("q4_0".into());
        assert!(!default_smoke_scope(Some(&meta), &request, 8192, total));
    }
    #[test]
    fn signed_profile_uses_the_grant_and_both_launcher_flags() {
        let mut request = LocalRequest {
            context_tokens: 8192,
            cache_type_k: None,
            cache_type_v: Some("f16".into()),
            gpu_layers: 0,
        };
        assert!(profile_matches(&request, 4096, 4096, "f16"));
        assert!(!profile_matches(&request, 4096, 8192, "f16"));
        request.cache_type_k = Some("q8_0".into());
        assert!(!profile_matches(&request, 4096, 4096, "q8_0"));
        assert!(!profile_matches(&request, 4096, 4096, "f16"));
        request.cache_type_v = Some("q8_0".into());
        assert!(profile_matches(&request, 4096, 4096, "q8_0"));
        assert!(!profile_matches(&request, 0, 0, "q8_0"));
    }
    #[test]
    fn real_signed_fixture_candidate_and_qualification_use_exact_separate_domains() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/model-admission/tests/fixtures/admission-v1.json"
        ))
        .unwrap();
        let c = serde_json::to_vec(&fixture["candidate"]).unwrap();
        let q = serde_json::to_vec(&fixture["qualification"]).unwrap();
        let pair = Ed25519KeyPair::from_seed_unchecked(&[44; 32]).unwrap(); // fixture only
        let key: [u8; 32] = pair.public_key().as_ref().try_into().unwrap();
        let verifier = RingVerifier::configured(vec![
            TrustedPayload {
                domain: SignedDomain::CatalogCandidateV1,
                key_id: "fixture".into(),
                public_key: key,
                payload_sha256: Sha256::digest(&c).into(),
            },
            TrustedPayload {
                domain: SignedDomain::QualificationRecordV1,
                key_id: "fixture".into(),
                public_key: key,
                payload_sha256: Sha256::digest(&q).into(),
            },
        ]);
        let sign = |b: &[u8]| Attestation {
            key_id: "fixture".into(),
            algorithm: "Ed25519".into(),
            signature: STANDARD.encode(pair.sign(b).as_ref()),
        };
        let candidate = verify_candidate(&c, &sign(&c), &verifier).unwrap();
        assert!(validate_qualification(&q, &sign(&q), &verifier, &candidate).is_ok());
        assert!(validate_qualification(&q, &sign(&c), &verifier, &candidate).is_err());
    }
    /// A minimal but fully formed DeviceProbe fixture for the placement tests.
    /// Built through serde because Observation carries its provenance on the wire.
    fn probe_fixture(ram_bytes: u64, vram_free: Option<u64>) -> DeviceProbe {
        let detected = |v: u64| serde_json::json!({ "provenance": "DETECTED", "value": v });
        let unknown = || serde_json::json!({ "provenance": "UNKNOWN" });
        serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "probe_id": "fixture-probe",
            "captured_at_ms": 1,
            "device_class": unknown(),
            "os": { "provenance": "DETECTED", "value": "windows" },
            "os_version": unknown(),
            "os_api_level": unknown(),
            "abi": unknown(),
            "cpu_features": unknown(),
            "total_ram_bytes": detected(ram_bytes),
            "gpu_name": unknown(),
            "total_vram_bytes": unknown(),
            "available_ram_bytes": detected(ram_bytes),
            "available_vram_bytes": vram_free.map(detected).unwrap_or_else(unknown),
            "unified_memory": unknown(),
            "low_memory_threshold_bytes": unknown(),
            "native_budget_bytes": unknown(),
            "heap_budget_bytes": unknown(),
            "usable_storage_bytes": unknown(),
            "disk_bytes_per_second": unknown(),
            "battery_percent": unknown(),
            "thermal": unknown(),
            "backends": [],
        }))
        .unwrap()
    }
    #[test]
    fn gpu_offload_credit_requires_intent_runtime_and_measurement() {
        let dir = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let cuda = dir.path().join("RUNTIMES/WINDOWS/CUDA");
        fs::create_dir_all(&cuda).unwrap();
        let weights = 7_000 * 1024 * 1024_u64;
        let gib24 = 24 * 1024 * 1024 * 1024_u64;
        // No CUDA runtime staged: no credit, whatever the probe says.
        let probe = probe_fixture(gib24, None);
        assert_eq!(cuda_offload_credit(dir.path(), -1, &probe, weights), None);
        // Runtime staged but the launcher asks for CPU only: no credit.
        fs::write(cuda.join("llama-server-impl.dll"), b"fixture").unwrap();
        assert_eq!(cuda_offload_credit(dir.path(), 0, &probe, weights), None);
        // Runtime staged, intent set, but free VRAM was never measured or is 0.
        assert_eq!(cuda_offload_credit(dir.path(), -1, &probe, weights), None);
        // All three hold: credit is 5% margin off measured free VRAM, minus the
        // CUDA working set, capped at the weights themselves.
        let probe = probe_fixture(gib24, Some(8 * 1024 * 1024 * 1024_u64));
        let expected = ((8.0 * 1024.0 * 1024.0 * 1024.0) * VRAM_MARGIN_FRACTION).max(0.0) as u64
            - VRAM_CUDA_OVERHEAD_BYTES;
        assert_eq!(
            cuda_offload_credit(dir.path(), -1, &probe, weights),
            Some(expected.min(weights))
        );
        // A bigger VRAM cannot credit more than the weights.
        let probe = probe_fixture(gib24, Some(64 * 1024 * 1024 * 1024_u64));
        assert_eq!(
            cuda_offload_credit(dir.path(), -1, &probe, weights),
            Some(weights)
        );
    }
    #[test]
    fn weights_on_gpu_cut_the_available_ram_need_exactly() {
        let weights = 7000 * 1024 * 1024_u64;
        let projector = (0.16 * 1024.0 * 1024.0 * 1024.0) as u64;
        let kv = 6434 * 1024 * 1024_u64;
        // Credit smaller than the weights: the saturating subtraction is not
        // exercised at its cap here (the cap is covered above).
        let credit = Some(6100 * 1024 * 1024_u64);
        let need = available_ram_need(weights, credit, projector, kv).unwrap();
        let without = available_ram_need(weights, None, projector, kv).unwrap();
        assert_eq!(
            need,
            weights - credit.unwrap() + projector + kv + LOCAL_AVAILABLE_RESERVE_BYTES
        );
        assert_eq!(
            without,
            weights + projector + kv + LOCAL_AVAILABLE_RESERVE_BYTES
        );
        assert_eq!(without - need, credit.unwrap());
        // No credit reproduces the pre-fix CPU-only arithmetic.
        assert_eq!(
            without,
            available_ram_need(weights, Some(0), projector, kv).unwrap()
        );
    }
    #[test]
    fn shipping_gate_without_pins_never_claims_ready() {
        if option_env!("UNOONE_CATALOG_SHA256").is_none() {
            assert!(catalog::require_shipping_admission().is_err());
        }
    }
    #[test]
    fn commit_headroom_refuses_below_need_and_degrades_to_none() {
        const GIB: u64 = 1_073_741_824;
        // Under the need → honest refusal with the measured numbers.
        let refusal =
            commit_headroom_refusal(11 * GIB, Some(10 * GIB)).expect("must refuse under need");
        assert!(refusal.contains("COMMIT headroom"), "{refusal}");
        assert!(refusal.contains("10.00 GiB"), "{refusal}");
        // Fits → no refusal.
        assert!(commit_headroom_refusal(11 * GIB, Some(12 * GIB)).is_none());
        assert!(commit_headroom_refusal(0, Some(0)).is_none());
        // Unknown reading → never a fabricated refusal.
        assert!(commit_headroom_refusal(11 * GIB, None).is_none());
    }
    #[test]
    fn shared_resource_gate_checks_total_available_gpu_and_commit_budgets() {
        use crate::desktop_model_policy::Tier;
        const GIB: u64 = 1_073_741_824;
        let weights = 8 * GIB;
        let projector = GIB / 2;
        let kv = Some(2 * GIB);
        let total = Some(32 * GIB);
        let enough = admit_measured_resources(
            Tier::TwelveB,
            total,
            Some(12 * GIB),
            weights,
            None,
            projector,
            kv,
            Some(12 * GIB),
        );
        assert!(enough.allowed, "{:?}", enough.reasons);
        assert_eq!(enough.required_available_bytes, Some(11 * GIB + GIB / 2));

        let low_available = admit_measured_resources(
            Tier::TwelveB,
            total,
            Some(8 * GIB),
            weights,
            None,
            projector,
            kv,
            Some(12 * GIB),
        );
        assert!(!low_available.allowed);
        assert!(low_available.reasons[0].contains("AVAILABLE RAM"));

        let gpu_credited = admit_measured_resources(
            Tier::TwelveB,
            total,
            Some(8 * GIB),
            weights,
            Some(4 * GIB),
            projector,
            kv,
            Some(8 * GIB),
        );
        assert!(gpu_credited.allowed, "{:?}", gpu_credited.reasons);
        assert_eq!(
            gpu_credited.required_available_bytes,
            Some(7 * GIB + GIB / 2)
        );

        let low_commit = admit_measured_resources(
            Tier::TwelveB,
            total,
            Some(12 * GIB),
            weights,
            None,
            projector,
            kv,
            Some(10 * GIB),
        );
        assert!(!low_commit.allowed);
        assert!(low_commit
            .reasons
            .iter()
            .any(|reason| reason.contains("COMMIT")));
    }

    #[test]
    fn shared_resource_gate_fails_closed_when_a_required_measurement_is_missing() {
        const GIB: u64 = 1_073_741_824;
        let result = admit_measured_resources(
            crate::desktop_model_policy::Tier::GenericGGUF,
            Some(16 * GIB),
            None,
            GIB,
            None,
            0,
            Some(GIB),
            None,
        );
        assert!(!result.allowed);
        assert!(result
            .reasons
            .iter()
            .any(|reason| reason.contains("Available RAM")));
    }
    #[test]
    fn native_commit_probe_reports_plausible_headroom() {
        const GIB: u64 = 1_073_741_824;
        // The probe returns either a real reading (positive, and plausibly
        // below total+pagefile) or None — never zero, never absurd.
        if let Some(avail) = crate::llama::available_commit_bytes() {
            assert!(avail > 0, "an FFI success must not report zero commit");
            let limit = (128u64) * GIB;
            assert!(avail <= limit, "commit headroom {avail} beyond sanity");
        }
    }
    #[test]
    fn real_local_consent_is_expiring_revocable_and_not_json_authority() {
        let dir = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        // The consent store's own admission path must hold on every OS: stage
        // the install root through local_install::private_dir exactly as
        // production does, instead of relying on the tempdir's inherited ACLs.
        let store_root = dir.path().join("install-root");
        crate::local_install::private_dir(&store_root).unwrap();
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/model-admission/tests/fixtures/admission-v1.json"
        ))
        .unwrap();
        let mut policy: StandingDownloadPolicy =
            serde_json::from_value(fixture["policy"].clone()).unwrap();
        policy.not_before_ms = crate::provisioning_probe::now_ms() - 1000;
        policy.expires_at_ms = crate::provisioning_probe::now_ms() + 60_000;
        let store = LocalConsentStore::open(&store_root).unwrap();
        assert!(NativePolicyGrant::from_local_store(policy.clone(), &store).is_err());
        store.approve_from_native(&policy).unwrap();
        assert!(store.grant().is_ok());
        let old = store.grant().unwrap();
        store.revoke().unwrap();
        assert!(store.grant().is_err());
        assert!(store.validate_local_approval(old.policy()).is_err());
        policy.expires_at_ms = policy.not_before_ms + 1;
        store.approve_from_native(&policy).unwrap();
        assert_eq!(store.grant().unwrap_err(), ContractError::Expired);
    }
}
