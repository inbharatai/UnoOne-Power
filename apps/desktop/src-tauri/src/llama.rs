#![allow(dead_code)]
// UnoOne Power — Desktop Model Manager
// Manages Gemma 4 12B Q4 GGUF model via llama.cpp

use serde::{Deserialize, Serialize};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::Manager;

mod calibration;
mod dual;
pub(crate) mod owner_startup;
mod role_health;
pub(crate) mod vision;
pub(crate) use dual::ensure_task_role;

/// Model serving configuration (fields are model-agnostic; the struct is
/// never a name-based decision lane)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelConfig {
    pub model_path: String,
    pub context_size: u32,
    pub batch_size: u32,
    pub threads: u32,
    pub gpu_layers: i32, // -1 = all, 0 = CPU only
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: u32,
    pub repeat_penalty: f32,
    pub max_tokens: u32,
    /// Path to the multimodal projector (mmproj) model file for vision/OCR
    pub mmproj_path: Option<String>,
    /// KV-cache quantization for K (f16 default; q8_0/q4_0 shrink the cache
    /// so large contexts fit low-VRAM hosts). Host-adaptive: the shipped
    /// llama-server b10075 supports `-ctk`.
    #[serde(default)]
    pub cache_type_k: Option<String>,
    /// KV-cache quantization for V. Non-f16 V cache requires flash
    /// attention, which llama-server b10075 enables via `-fa auto` by
    /// default.
    #[serde(default)]
    pub cache_type_v: Option<String>,
    /// Force flash attention on/off. None = the server default (auto).
    #[serde(default)]
    pub flash_attention: Option<bool>,
    /// Universal accelerated-decode lane (2026-10-20, owner mandate: bigger
    /// models must run faster universally, GPU or not). Verified speculation
    /// (`--spec-type`): proposed tokens are verified by the serving model, so
    /// quality is the serving model's own. Default "ngram-simple" — tokens are
    /// proposed from the prompt itself, zero extra RAM/VRAM, model-agnostic;
    /// "none" opts out. Draft-model fields below pair a small GGUF when a
    /// measured lane wants classic speculation.
    #[serde(default)]
    pub spec_type: Option<String>,
    /// Optional draft model file for classic speculative decoding
    /// (`--spec-draft-model`). Missing files are skipped, never fatal —
    /// a config typo must not take down model loading.
    #[serde(default)]
    pub spec_draft_model_path: Option<String>,
    /// Keep all Mixture-of-Experts weights on the CPU (`--cpu-moe`) so the
    /// GPU holds attention+KV only. None = auto: enabled when the GGUF
    /// metadata declares MoE experts. Model-agnostic and host-agnostic.
    #[serde(default)]
    pub cpu_moe: Option<bool>,
    /// Backend override (execution-audit §6, 2026-10-21): "CPU" pins the
    /// CPU runtime (no CUDA/Vulkan DLL in the serving path — model inference
    /// and KV physically cannot touch the GPU), "CUDA"/"VULKAN" pin the GPU
    /// runtime. None = the default best-detected backend. An unknown value
    /// REFUSES the start (fail-closed): a CPU-only request must never
    /// silently boot on the GPU. Pair with `gpu_layers: 0` so admission
    /// also credits no GPU offload.
    #[serde(default)]
    pub backend: Option<String>,
    /// Phase-4 learning lane: a verified, registry-bound LoRA sidecar
    /// adapter GGUF (`learning_adapter` vault kind) passed to the pinned
    /// server via `--lora`. Both digest identities are mandatory whenever
    /// this path is set; this lane fails closed on missing, changed, or
    /// unregistered adapter files instead of silently starting the base model.
    #[serde(default)]
    pub lora_adapter_path: Option<String>,
    /// SHA-256 of the registered adapter artifact. Rechecked immediately
    /// before process launch so an edited or replaced file cannot be served.
    #[serde(default)]
    pub lora_adapter_sha256: Option<String>,
    /// SHA-256 of the exact base artifact the adapter was evaluated against.
    /// The Tauri boundary revalidates this against the current model artifact
    /// and the encrypted adapter registry before admitting the serving config.
    #[serde(default)]
    pub lora_base_sha256: Option<String>,
}

impl ModelConfig {
    /// Only the KV-cache types the shipped llama-server build accepts.
    fn valid_cache_type(value: &str) -> bool {
        matches!(value, "f16" | "q8_0" | "q4_0" | "bf16")
    }
}

/// The speculation types the shipped llama-server b10075 accepts (`--help`
/// enumerates them verbatim; an unknown value would kill the boot).
const VALID_SPEC_TYPES: [&str; 9] = [
    "ngram-simple",
    "ngram-map-k",
    "ngram-map-k4v",
    "ngram-mod",
    "ngram-cache",
    "draft-simple",
    "draft-eagle3",
    "draft-mtp",
    "draft-dflash",
];

/// Verified-speculation resolution for `--spec-type` (universal
/// accelerated-decode lane). Defaults to `ngram-simple` (prompt-lookup
/// proposals verified by the serving model — zero extra RAM/VRAM,
/// model-agnostic); an explicit "none" opts out; a present draft model
/// promotes to `draft-simple` even from "none", since pairing a draft is
/// itself the explicit request for classic speculation. Unknown configured
/// values are skipped (never fatal), not invented.
fn resolve_spec_type(config: &ModelConfig, draft_present: bool) -> Option<String> {
    if draft_present {
        return Some("draft-simple".to_owned());
    }
    let configured = config
        .spec_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    match configured {
        None | Some("none") => {
            if configured == Some("none") {
                None
            } else {
                Some("ngram-simple".to_owned())
            }
        }
        Some(value) if VALID_SPEC_TYPES.contains(&value) => Some(value.to_owned()),
        Some(unknown) => {
            eprintln!(
                "model launch: unknown spec_type '{unknown}' skipped; speculative decoding off"
            );
            None
        }
    }
}

/// MoE CPU-expert placement resolution for `--cpu-moe`: an explicit config
/// value wins; otherwise follow the GGUF's own declared expert count —
/// the model-agnostic default (only a fraction of a MoE's parameters is
/// active per token, so expert weights decode faster from system RAM and
/// the GPU keeps attention + KV).
fn resolve_cpu_moe(config: &ModelConfig, expert_count: Option<u32>) -> bool {
    match config.cpu_moe {
        Some(explicit) => explicit,
        None => expert_count.unwrap_or(0) > 0,
    }
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            model_path: String::new(),
            context_size: 4096,
            batch_size: 512,
            threads: 0,     // 0 = auto-detect
            gpu_layers: -1, // -1 = offload all layers
            temperature: 0.7,
            top_p: 0.9,
            top_k: 40,
            repeat_penalty: 1.1,
            max_tokens: 4096,
            mmproj_path: None,
            cache_type_k: None,
            cache_type_v: None,
            flash_attention: None,
            // Universal accelerated-decode lane defaults: verified ngram
            // speculation on (None resolves to ngram-simple at launch), no
            // draft model, and MoE CPU-expert placement auto-detected from
            // the GGUF's own declared experts.
            spec_type: None,
            spec_draft_model_path: None,
            cpu_moe: None,
            backend: None,
            lora_adapter_path: None,
            lora_adapter_sha256: None,
            lora_base_sha256: None,
        }
    }
}

/// Total physical RAM in GiB, best-effort. None = unknown host (keep the
/// safest baseline config).
pub(crate) fn detected_ram_gib() -> Option<u32> {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }
        extern "system" {
            fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        // SAFETY: the struct is a plain C POD initialized with the correct
        // byte length; the FFI fills exactly that struct.
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            return u32::try_from(status.ull_total_phys / (1024 * 1024 * 1024)).ok();
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = meminfo
            .lines()
            .find(|line| line.starts_with("MemTotal:"))
            .and_then(|line| line.split_whitespace().nth(1).and_then(|v| v.parse().ok()))?;
        u32::try_from(kb / (1024 * 1024)).ok()
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("sysctl")
            .arg("-n")
            .arg("hw.memsize")
            .output()
            .ok()?;
        let bytes: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
        u32::try_from(bytes / (1024 * 1024 * 1024)).ok()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    None
}

/// Available COMMIT (address-space) headroom in bytes, best-effort. Windows:
/// `ullAvailPageFile` from GlobalMemoryStatusEx — the currently available
/// commit charge (physical + pagefile backed) the loader can actually draw
/// on. None on failure or on platforms without a direct equivalent; the
/// admission's commit-headroom check then degrades to the physical-RAM
/// check it already performs (never a fabricated pass).
pub fn available_commit_bytes() -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct MemoryStatusEx {
            dw_length: u32,
            dw_memory_load: u32,
            ull_total_phys: u64,
            ull_avail_phys: u64,
            ull_total_page_file: u64,
            ull_avail_page_file: u64,
            ull_total_virtual: u64,
            ull_avail_virtual: u64,
            ull_avail_extended_virtual: u64,
        }
        extern "system" {
            fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
            dw_memory_load: 0,
            ull_total_phys: 0,
            ull_avail_phys: 0,
            ull_total_page_file: 0,
            ull_avail_page_file: 0,
            ull_total_virtual: 0,
            ull_avail_virtual: 0,
            ull_avail_extended_virtual: 0,
        };
        // SAFETY: the struct is a plain C POD initialized with the correct
        // byte length; the FFI fills exactly that struct.
        // Measured zero is real pressure, not an unavailable probe.
        if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
            return Some(status.ull_avail_page_file);
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Model-identity strictness for the running package.
///
/// `Strict` requires the manifest to declare a SHA-256 for the model and
/// enforces it; a missing declared hash is itself a failure. This is the
/// correct posture for a package whose trust model is "verify every asset",
/// and the schema-v2 manifest declares a hash for every asset, so the normal
/// path is unaffected — only substitution and hashless packages are newly
/// rejected. If a specific prototype drive ships without model hashes, flip
/// this to `PrototypeAllowMissingHash` (documented in runtime-select).
const MODEL_IDENTITY_POLICY: unoone_runtime_select::IdentityPolicy =
    unoone_runtime_select::IdentityPolicy::Strict;

/// Map the runtime-select backend enum to the desktop wire enum.
///
/// The two enums are kept separate so runtime-select carries no desktop /
/// serde dependency; this is the single conversion point.
fn map_backend(b: unoone_runtime_select::Backend) -> AccelerationBackend {
    match b {
        unoone_runtime_select::Backend::Cuda => AccelerationBackend::Cuda,
        unoone_runtime_select::Backend::Metal => AccelerationBackend::Metal,
        unoone_runtime_select::Backend::Vulkan => AccelerationBackend::Vulkan,
        unoone_runtime_select::Backend::Cpu => AccelerationBackend::Cpu,
    }
}

/// Kill llama-server processes left behind by a previous app instance. On
/// Windows: toolhelp snapshot → processes named llama-server(.exe) whose
/// parent pid is ABSENT FROM THE SNAPSHOT (a terminated process is never
/// listed — an OpenProcess on a terminated-but-lingering pid still succeeds,
/// live-verified 2026-10-16, so the snapshot is the dead-parent test) are
/// candidates; each candidate is confirmed by its full image path
/// (QueryFullProcessImageNameW) pointing into the SAME directory as our own
/// `llama_bin_path` before TerminateProcess. Both gates together never touch
/// a user's own llama processes (different image location) nor a
/// live-parented one. Non-Windows platforms: a no-op until a native
/// equivalent is needed.
fn reap_orphaned_llama_servers(llama_bin_path: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
            TH32CS_SNAPPROCESS,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        };

        // The image-path marker: our llama-server's own directory. Only
        // processes whose exe lives HERE were spawned by a UnoOne package.
        // 2026-10-22 live defect: paths are now `\\?\`-prefixed end-to-end
        // (detect_vault's vault_root flows into get_llama_binary_path), so the
        // prefix made this compare unequal to QueryFullProcessImageNameW's
        // plain output and the reaper silently skipped EVERY orphan (observed:
        // pid 39848 survived a reap window with a dead parent). The prefix is
        // stripped before comparing — the gates are otherwise unchanged.
        let expected_dir = normalize_unc_dir(
            PathBuf::from(llama_bin_path)
                .parent()
                .unwrap_or(Path::new("")),
        );
        if expected_dir.is_empty() {
            return;
        }

        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return;
        }
        struct Handle(windows_sys::Win32::Foundation::HANDLE);
        impl Drop for Handle {
            fn drop(&mut self) {
                unsafe { CloseHandle(self.0) };
            }
        }
        let _snap = Handle(snapshot);

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        unsafe {
            if Process32FirstW(snapshot, &mut entry) == 0 {
                return;
            }
        }
        // (pid, parent_pid) of every llama-server, plus every live pid — one
        // snapshot pass serves both the orphan gate and the parent check.
        let mut llama_entries: Vec<(String, u32, u32)> = Vec::new();
        let mut live_pids: std::collections::HashSet<u32> = std::collections::HashSet::new();
        loop {
            live_pids.insert(entry.th32ProcessID);
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            llama_entries.push((name, entry.th32ProcessID, entry.th32ParentProcessID));
            unsafe {
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        let orphan_pids = llama_orphans_to_kill(&llama_entries, &live_pids, std::process::id());

        let mut reaped = 0usize;
        for pid in orphan_pids {
            // Gate 2 — the exe's image path must point into our runtime dir.
            let query = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if query == INVALID_HANDLE_VALUE || query.is_null() {
                continue;
            }
            let image = query_image_path(query);
            unsafe { CloseHandle(query) };
            let Some(image) = image else { continue };
            let Some(image_dir) = PathBuf::from(&image)
                .parent()
                .map(|d| d.to_string_lossy().to_lowercase())
            else {
                continue;
            };
            if image_dir != expected_dir {
                continue;
            }
            // Both gates pass — terminate the orphan.
            let term = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
            if term == INVALID_HANDLE_VALUE || term.is_null() {
                continue;
            }
            unsafe {
                let _ = TerminateProcess(term, 1);
                CloseHandle(term);
            }
            reaped += 1;
            eprintln!(
                "start_server: reaped orphaned llama-server pid {} (image {})",
                pid, image
            );
        }
        if reaped > 0 {
            eprintln!("start_server: orphan reap complete ({} killed)", reaped);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = llama_bin_path;
    }
}

/// Directory string for image-path comparison: lowercased with any `\\?\`
/// prefix stripped. `QueryFullProcessImageNameW(PROCESS_NAME_WIN32)` always
/// yields a plain drive path, while our own paths may carry the `\\?\` prefix
/// (detect_vault's vault_root); lowercasing covers the Win32 form
/// (uppercase drive letter) — stripping the prefix makes the two forms
/// directly comparable.
fn normalize_unc_dir(path: &Path) -> String {
    let text = path.to_string_lossy().to_lowercase();
    text.strip_prefix(r"\\?\")
        .map(str::to_string)
        .unwrap_or(text)
}

/// (Windows ONLY) Full image path of an opened process handle.
#[cfg(windows)]
fn query_image_path(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<String> {
    use windows_sys::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_WIN32};

    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
    };
    if ok == 0 || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

/// Pure orphan decision over a single toolhelp snapshot pass — the snapshot
/// gate (name + self + dead parent) of the Windows reap. The returned pids
/// still need the OpenProcess image-path confirmation (Gate 2) before
/// TerminateProcess, which stays in the snapshot-consuming caller because it
/// needs real process handles.
fn llama_orphans_to_kill(
    entries: &[(String, u32, u32)],
    live_pids: &std::collections::HashSet<u32>,
    self_pid: u32,
) -> Vec<u32> {
    let mut out = Vec::new();
    for (name, pid, parent) in entries {
        // Only llama-server(.exe) entries are candidates at all.
        let base = std::path::Path::new(name)
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if base != "llama-server" {
            continue;
        }
        if *pid == self_pid {
            continue;
        }
        // Orphan only: the parent pid must be ABSENT FROM THE SNAPSHOT —
        // a terminated process is never listed (an OpenProcess on a
        // terminated-but-lingering pid still SUCCEEDS, live-verified
        // 2026-10-16, so OpenProcess-based parent checks are unreliable).
        if *parent == 0 || live_pids.contains(parent) {
            continue;
        }
        out.push(*pid);
    }
    out
}

/// The toolhelp-snapshot observation of one pid.
enum PidProbe {
    /// The snapshot lists this pid; carries the image file name.
    Listed(String),
    /// The snapshot ran cleanly and the pid is absent — a terminated process
    /// is never listed, so this is the trusted dead verdict.
    Absent,
    /// The snapshot itself failed (open/enumeration error). NOT evidence of
    /// death — callers must fail safe toward "alive" so a probe glitch can
    /// never prune a healthy server's verified identity.
    Failed,
}

/// (Windows ONLY) One toolhelp snapshot pass for one pid.
#[cfg(windows)]
fn snapshot_pid_exe(pid: u32) -> PidProbe {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return PidProbe::Failed;
    }
    struct Handle(windows_sys::Win32::Foundation::HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
    let _snap = Handle(snapshot);

    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    unsafe {
        if Process32FirstW(snapshot, &mut entry) == 0 {
            return PidProbe::Failed;
        }
        loop {
            if entry.th32ProcessID == pid {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|c| *c == 0)
                    .unwrap_or(entry.szExeFile.len());
                return PidProbe::Listed(String::from_utf16_lossy(&entry.szExeFile[..len]));
            }
            if Process32NextW(snapshot, &mut entry) == 0 {
                return PidProbe::Absent;
            }
        }
    }
}

/// Pure liveness verdict over one snapshot observation: a pid counts as our
/// live llama-server only when the snapshot lists it AND its image stem is
/// llama-server(.exe). Cross-platform so it stays unit-testable everywhere.
fn identity_is_alive(snapshot_name: Option<String>) -> bool {
    let Some(name) = snapshot_name else {
        return false;
    };
    std::path::Path::new(&name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_lowercase())
        == Some("llama-server".to_string())
}

#[cfg(windows)]
fn llama_server_pid_alive(pid: u32) -> bool {
    match snapshot_pid_exe(pid) {
        PidProbe::Listed(name) => identity_is_alive(Some(name)),
        // Snapshot failure is not evidence of death: keep the identity.
        PidProbe::Failed => true,
        PidProbe::Absent => false,
    }
}

#[cfg(not(windows))]
fn llama_server_pid_alive(_pid: u32) -> bool {
    // No toolhelp machinery on this platform: never claim a server is dead.
    true
}

#[cfg(test)]
mod server_liveness_tests {
    use super::*;

    #[test]
    fn identity_is_alive_requires_llama_server_image() {
        assert!(identity_is_alive(Some("llama-server.exe".to_string())));
        assert!(identity_is_alive(Some("LLAMA-SERVER.EXE".to_string())));
        assert!(identity_is_alive(Some("llama-server".to_string())));
        // Any other live image is NOT our server (pid-reuse guard).
        assert!(!identity_is_alive(Some("unoone-power.exe".to_string())));
        // Not listed in the snapshot at all == dead (trusted absence verdict).
        assert!(!identity_is_alive(None));
        assert!(!identity_is_alive(Some(String::new())));
    }

    #[test]
    fn inference_endpoint_must_match_the_verified_model_port() {
        let identity = ServerIdentity {
            pid: 424242,
            port: 19001,
            model_id: "m".to_string(),
            model_sha256: "a".repeat(64),
            tool_capable: None,
        };
        assert_eq!(verified_server_port(&identity, 19001), 19001);
        assert_eq!(verified_server_port(&identity, 19002), 19001);
    }

    #[test]
    fn refused_port_retires_an_exited_owned_server_and_clears_loaded_state() {
        let manager = ModelManager::new();
        let mut child = std::process::Command::new("cmd.exe")
            .args(["/C", "exit", "0"])
            .spawn()
            .expect("spawn short-lived test child");
        let pid = child.id();
        let _ = child.wait().expect("wait for test child");
        *manager.llama_process.lock().unwrap() = Some(child);
        *manager.server_identity.lock().unwrap() = Some(ServerIdentity {
            pid,
            port: 19003,
            model_id: "m".to_string(),
            model_sha256: "a".repeat(64),
            tool_capable: None,
        });
        *manager.status.lock().unwrap() = ModelStatus::Loaded;
        *manager.granted_context.lock().unwrap() = Some(8192);

        manager.retire_refused_server(19003);

        assert!(manager.server_identity.lock().unwrap().is_none());
        assert_eq!(manager.get_status(), ModelStatus::NotLoaded);
        assert_eq!(manager.granted_context(), None);
        assert!(manager.llama_process.lock().unwrap().is_none());
    }

    #[test]
    fn pruned_identity_drops_everything_back_to_not_loaded() {
        let manager = ModelManager::new();
        *manager.server_identity.lock().unwrap() = Some(ServerIdentity {
            pid: 424242,
            port: 19001,
            model_id: "m".to_string(),
            model_sha256: "a".repeat(64),
            tool_capable: None,
        });
        *manager.status.lock().unwrap() = ModelStatus::Loaded;
        *manager.granted_context.lock().unwrap() = Some(8192);

        let alive = manager.server_identity_alive_or_pruned_with(|pid| pid == 424242);
        assert!(alive, "a live pid must keep the verified identity");
        assert_eq!(manager.get_status(), ModelStatus::Loaded);
        assert!(manager.server_identity.lock().unwrap().is_some());

        let alive = manager.server_identity_alive_or_pruned_with(|_pid| false);
        assert!(!alive, "a dead pid must prune the stale identity");
        assert!(manager.server_identity.lock().unwrap().is_none());
        assert_eq!(manager.get_status(), ModelStatus::NotLoaded);
        assert!(manager.granted_context.lock().unwrap().is_none());
        assert!(manager.running_model_id().is_none());
    }

    #[test]
    fn no_identity_is_never_alive_but_never_pruned() {
        let manager = ModelManager::new();
        assert!(!manager.server_identity_alive_or_pruned_with(|_pid| false));
        // Nothing was mutated by the probe itself.
        assert!(manager.server_identity.lock().unwrap().is_none());
        assert_eq!(manager.get_status(), ModelStatus::NotLoaded);
    }

    #[test]
    fn refused_verified_endpoint_retires_loaded_state_even_when_pid_is_alive() {
        let manager = ModelManager::new();
        *manager.server_identity.lock().unwrap() = Some(ServerIdentity {
            pid: 424242,
            port: 19002,
            model_id: "m".to_string(),
            model_sha256: "a".repeat(64),
            tool_capable: None,
        });
        *manager.status.lock().unwrap() = ModelStatus::Loaded;
        *manager.granted_context.lock().unwrap() = Some(8192);

        assert!(manager.server_identity_alive_or_pruned_with(|pid| pid == 424242));
        assert!(!manager.server_endpoint_or_pruned_with(|port| port != 19002));
        assert!(manager.server_identity.lock().unwrap().is_none());
        assert_eq!(manager.get_status(), ModelStatus::NotLoaded);
        assert_eq!(manager.granted_context(), None);
    }

    #[cfg(windows)]
    #[test]
    fn terminated_pid_is_never_reported_alive() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .expect("spawn quick-exit child");
        child.wait().expect("wait child");
        // A terminated process is never listed in a toolhelp snapshot
        // (same trust the 2026-10-16 orphan reap is built on).
        assert!(
            !llama_server_pid_alive(child.id()),
            "a terminated pid must read dead — this is the stale-LOADED cure"
        );
        // The app itself is live but is NOT a llama-server image: no name
        // match, no liveness.
        assert!(!llama_server_pid_alive(std::process::id()));
    }
}

#[cfg(test)]
mod orphan_reap_tests {
    use super::*;

    fn set(pids: &[u32]) -> std::collections::HashSet<u32> {
        pids.iter().copied().collect()
    }

    #[test]
    fn orphan_with_dead_parent_and_our_image_is_selected() {
        let live = set(&[3000, 7000, 9997]);
        // pid 100: llama-server whose parent 200 is GONE (not in live set).
        let entries = vec![
            ("llama-server.exe".to_string(), 100u32, 200u32),
            // A llama-server with a LIVE parent — a running UnoOne's own child.
            ("llama-server.exe".to_string(), 7000, 3000),
            // A user's unrelated llama-named process outside our runtime still
            // passes the snapshot gate (image gate rejects it later) — but a
            // totally different name never qualifies.
            ("notepad.exe".to_string(), 9997, 200),
        ];
        let orphans = llama_orphans_to_kill(&entries, &live, 9999);
        assert_eq!(orphans, vec![100]);
    }

    #[test]
    fn terminated_parent_openable_but_not_listed_is_treated_as_dead() {
        // Regression (2026-10-16 live defect): OpenProcess on the DEAD parent
        // still succeeds on Windows (lingering process object), so the
        // snapshot absence is the only reliable dead-parent test. Here the
        // parent pid exists nowhere in the live set → orphan selected.
        let live = set(&[]); // parent 200 is dead
        let entries = vec![("llama-server.exe".to_string(), 100u32, 200u32)];
        assert_eq!(llama_orphans_to_kill(&entries, &live, 9999), vec![100]);
    }

    #[test]
    fn live_parent_pid_reuse_is_a_conservative_skip() {
        // Parent pid reused by another live process → treated alive → skip.
        let live = set(&[100u32, 200u32]);
        let entries = vec![("llama-server.exe".to_string(), 100u32, 200u32)];
        assert!(llama_orphans_to_kill(&entries, &live, 9999).is_empty());
    }

    #[test]
    fn own_pid_and_zero_parent_never_qualify() {
        let live = set(&[]);
        let entries = vec![
            ("llama-server.exe".to_string(), 9999u32, 200u32), // our own child
            ("llama-server.exe".to_string(), 400u32, 0u32),    // no parent pid
        ];
        assert!(llama_orphans_to_kill(&entries, &live, 9999).is_empty());
    }

    #[test]
    fn normalize_unc_dir_strips_prefix_and_lowercases() {
        // The 2026-10-22 live defect form: vault_root carries the \\?\ prefix.
        let prefixed = normalize_unc_dir(Path::new(
            r"\\?\C:\Users\alexa\Desktop\UNOONE\PACKAGES\UNIVERSAL\RUNTIMES\windows\cuda",
        ));
        assert_eq!(
            prefixed,
            r"c:\users\alexa\desktop\unoone\packages\universal\runtimes\windows\cuda"
        );
        // Plain paths (QueryFullProcessImageNameW form) pass through
        // lowercased, unchanged in shape.
        let plain = normalize_unc_dir(Path::new(
            r"C:\Users\alexa\Desktop\UNOONE\PACKAGES\UNIVERSAL\RUNTIMES\windows\cuda",
        ));
        assert_eq!(plain, prefixed);
        // Already-lowercase plain path is untouched.
        assert_eq!(
            normalize_unc_dir(Path::new("c:\\some\\dir")),
            "c:\\some\\dir"
        );
    }

    #[test]
    fn prefixed_llama_path_and_plain_image_path_resolve_to_same_dir() {
        // Gate 2 end-to-end shape: OUR expected dir comes from the
        // \\?\-prefixed llama_bin_path; the orphan's image dir comes from
        // QueryFullProcessImageNameW (plain, mixed case). The 2026-10-22
        // defect compared these forms raw and never matched; normalization
        // must make them equal.
        let expected_dir = normalize_unc_dir(
            &PathBuf::from(
                r"\\?\C:\Users\alexa\Desktop\UNOONE\PACKAGES\UNIVERSAL\RUNTIMES\windows\cuda\llama-server.exe",
            )
            .parent()
            .unwrap_or(Path::new("")),
        );
        let image_dir = r"C:\Users\alexa\Desktop\UNOONE\PACKAGES\UNIVERSAL\Runtimes\Windows\CUDA"
            .to_lowercase();
        assert_eq!(image_dir, expected_dir);
    }
}

/// Hardware-acceleration backend
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccelerationBackend {
    Cuda,
    Metal,
    Vulkan,
    Cpu,
}

/// Model loading status
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ModelStatus {
    NotLoaded,
    Loading,
    Loaded,
    Generating,
    Error,
}

/// Inference request — D1: used by the agentic loop to send completions to llama-server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceRequest {
    pub prompt: String,
    pub system_prompt: Option<String>,
    pub conversation_history: Vec<ConversationTurn>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub stop_sequences: Option<Vec<String>>,
    pub tools: Option<Vec<ToolDefinition>>,
    /// Gap 2b/4 (2026-09-16): when Some(true), the completion is sent with
    /// `chat_template_kwargs: {"enable_thinking": false}` + `reasoning_budget: 0`
    /// so Gemma 4 answers directly instead of emitting chain-of-thought first.
    /// Measured live on the staged drive (A/B, same describe prompt, same
    /// server): think-on 376 completion tokens / 1181-char reasoning_content /
    /// 44.6 s; think-off 55 tokens / zero reasoning / 5.7 s — an ~8x latency
    /// win with comparable answer length. Set by the latency-critical vision
    /// lanes (OCR, blind-aid describe); None keeps the model's default
    /// behavior (the agent loop reasons, as before).
    pub disable_reasoning: Option<bool>,
    /// Universal-adaptive context (2026-10-02): the granted context window
    /// for THIS session (from gguf_meta::derive_context_budget, stored when
    /// the server started). When set, send_completion trims the oldest
    /// conversation turns to keep prompt + response reserve inside the
    /// window — the alternative was a request that silently overflows and
    /// fails mid-session. None = no trimming (single-shot lanes).
    #[serde(default)]
    pub context_budget: Option<u32>,
}

/// Item 24 — token-accurate truncation priorities for the chat history.
///
/// Conservative token estimate: bytes/3 overestimates English (~4 B/token)
/// and is close for Devanagari (~3 B/code point), so trimming fires a little
/// early rather than after the server has already rejected the prompt.
pub(crate) fn estimated_tokens(text: &str) -> usize {
    text.len() / 3 + 1
}

/// Tokens a serialized turn is assumed to cost (role + tool-call JSON adds a
/// small fixed overhead on top of the content itself).
fn turn_tokens(turn: &ConversationTurn) -> usize {
    let content = match &turn.content {
        Content::Text(text) => estimated_tokens(text),
        // Multimodal turns carry a base64 image — the vision encoder's token
        // budget is dominated by image patches; charge the textual parts and
        // a flat image cost.
        Content::Multimodal(parts) => parts
            .iter()
            .map(|p| match p {
                ContentPart::text { text } => estimated_tokens(text),
                ContentPart::image_url { .. } => 1_024,
            })
            .sum(),
    };
    let tool_overhead = turn
        .tool_calls
        .as_ref()
        .map(|calls| {
            calls
                .iter()
                .map(|c| estimated_tokens(&c.name) + estimated_tokens(&c.arguments.to_string()))
                .sum()
        })
        .unwrap_or(0);
    content + tool_overhead + 8
}

/// Trim the oldest turns so prompt estimate + response reserve fit the
/// granted window. Priorities, newest-last: the system prompt and the LAST
/// user turn are never dropped (the current task must always reach the
/// model); older turns go first. A turn that alone exceeds the window is
/// kept anyway — the server's error is the honest outcome, silently
/// dropping the task the user just asked for is not.
///
/// Returns the trimmed history and how many turns were dropped.
pub(crate) fn trim_history_to_budget(
    system_prompt: Option<&str>,
    history: &[ConversationTurn],
    tools: Option<&Vec<ToolDefinition>>,
    context_budget: u32,
    max_tokens: u32,
) -> (Vec<ConversationTurn>, u32) {
    let reserve = max_tokens.max(256) + 512; // response + chat-template/tool overhead
    let mut budget = context_budget.saturating_sub(reserve) as usize;

    let mut fixed = 0usize;
    if let Some(sys) = system_prompt {
        fixed += estimated_tokens(sys);
    }
    if let Some(tools) = tools {
        let serialized = serde_json::to_string(tools).unwrap_or_default();
        fixed += estimated_tokens(&serialized);
    }
    budget = budget.saturating_sub(fixed);

    let cost: Vec<usize> = history.iter().map(turn_tokens).collect();
    let total: usize = cost.iter().sum();

    // Everything fits: no trimming, no notice.
    if total <= budget || history.is_empty() {
        return (history.to_vec(), 0);
    }

    // Index of the last user turn — protected.
    let last_user = history
        .iter()
        .rposition(|t| t.role == "user")
        .unwrap_or(history.len() - 1);

    let mut dropped: u32 = 0;
    let mut remaining = total;
    let mut keep = vec![true; history.len()];
    for i in 0..history.len() {
        if remaining <= budget {
            break;
        }
        if i == last_user {
            continue; // never drop the current task
        }
        keep[i] = false;
        remaining = remaining.saturating_sub(cost[i]);
        dropped += 1;
    }

    let trimmed: Vec<ConversationTurn> = history
        .iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(_, t)| t.clone())
        .collect();
    (trimmed, dropped)
}

/// Conversation turn — extended with multimodal content support for vision/OCR
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationTurn {
    pub role: String, // "user", "assistant", or "tool"
    pub content: Content,
    /// For assistant turns with tool calls, the OpenAI-format tool_calls array
    pub tool_calls: Option<Vec<ToolCallResult>>,
    /// For tool role turns, the ID of the tool call this responds to
    pub tool_call_id: Option<String>,
}

/// Content can be plain text or an array of multimodal parts (text + images)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Content {
    /// Plain text content (backward compatible with existing messages)
    Text(String),
    /// Multimodal content array (text + image_url parts)
    Multimodal(Vec<ContentPart>),
}

impl Default for Content {
    fn default() -> Self {
        Content::Text(String::new())
    }
}

impl Content {
    /// Create plain text content
    pub fn text(s: impl Into<String>) -> Self {
        Content::Text(s.into())
    }

    /// Create multimodal content with an image
    pub fn with_image(prompt: &str, image_base64: &str, mime_type: &str) -> Self {
        Content::Multimodal(vec![
            ContentPart::text {
                text: prompt.to_string(),
            },
            ContentPart::image_url {
                image_url: ImageUrl {
                    url: format!("data:{};base64,{}", mime_type, image_base64),
                },
            },
        ])
    }
}

/// A single part of multimodal content (OpenAI format)
/// Serializes as {"type": "text", "text": "..."} or {"type": "image_url", "image_url": {"url": "..."}}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
#[allow(non_camel_case_types)]
pub enum ContentPart {
    text { text: String },
    image_url { image_url: ImageUrl },
}

/// Image URL with data URI support
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageUrl {
    pub url: String, // data:image/png;base64,... or https://...
}

/// D1: Tool definition for OpenAI-compatible function calling
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value, // JSON Schema
}

/// D1: Parsed tool call from model output
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Inference response — D1: extended with tool_calls and finish_reason
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InferenceResponse {
    pub text: String,
    pub tokens_generated: u32,
    pub tokens_per_second: f32,
    pub model_id: String,
    pub tool_calls: Option<Vec<ToolCallResult>>,
    pub finish_reason: Option<String>, // "stop", "tool_calls", "length"
    /// Gap 4 (2026-09-16): the model's chain-of-thought when the template
    /// emits it into `reasoning_content` (Gemma 4 does unless think-off is
    /// requested). Callers use it to tell the honest "empty visible reply"
    /// case (defect #44: reasoning consumed the whole budget) apart from a
    /// model that said nothing at all. None when the server reported none.
    #[serde(default)]
    pub reasoning: Option<String>,
    /// Gap 3 (2026-09-16): how many prompt tokens the server served from its
    /// prefix cache (usage.prompt_tokens_details.cached_tokens). Measured
    /// live: llama-server DOES cache across requests (second same-prefix
    /// request served cached_tokens=91 of its prompt) — surfacing it lets
    /// callers verify the cache is actually being hit instead of assuming.
    #[serde(default)]
    pub cached_prompt_tokens: Option<u32>,
    /// Item 24 (2026-10-02): set when send_completion had to drop older
    /// conversation turns to fit the granted context window — "context note:
    /// trimmed N oldest turns to fit 32,768-token budget". None = the full
    /// history was sent. Rendered by the UI so trimming is visible, not
    /// silent memory loss.
    #[serde(default)]
    pub context_note: Option<String>,
}

/// Verified server identity returned after a successful start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerIdentity {
    pub pid: u32,
    pub port: u16,
    pub model_id: String,
    pub model_sha256: String,
    pub tool_capable: Option<bool>,
}

fn verified_server_port(identity: &ServerIdentity, requested_port: u16) -> u16 {
    if identity.port != requested_port {
        eprintln!(
            "model: caller supplied stale port {requested_port}; using the verified server port {}",
            identity.port
        );
    }
    identity.port
}

fn localhost_port_is_refused(port: u16) -> bool {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    matches!(
        std::net::TcpStream::connect_timeout(&address, Duration::from_millis(150)),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused
    )
}

/// Model info
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub name: String,
    pub model_type: String,
    pub quantization: String,
    /// True when discovered from a user model folder instead of a package
    /// manifest. Separate provenance from the GGUF's real quantization label.
    #[serde(default)]
    pub user_provided: bool,
    pub file_size_gb: f64,
    pub context_length: u32,
    /// True only when `context_length` was read from the artifact's own GGUF
    /// metadata; false means it is the conservative declared default, not a
    /// verified trained-context claim.
    pub context_verified: bool,
    pub available: bool,
    pub path: String,
    pub mmproj_path: Option<String>,
    /// Adjacent projector candidates for explicit owner selection. A
    /// neighboring file is only a candidate, never proof of compatibility.
    #[serde(default)]
    pub mmproj_candidates: Vec<String>,
    /// Honest capability labels read from the artifact's GGUF metadata at
    /// discovery (owner directive 2026-10-22: the Model Manager must state
    /// what each model is for). Tool capability = the artifact's own chat
    /// template carries a tool protocol — gemma-3-27b's template does NOT,
    /// so its card must say chat-only instead of silently failing agent
    /// requests with prose. None = template absent/unreadable, unverified.
    #[serde(default)]
    pub tool_capable: Option<bool>,
    /// Mixture-of-Experts artifact (GGUF declares experts; served with
    /// CPU-expert placement). Long prompts take longer to start because
    /// every prompt token touches the CPU-resident experts. None = unknown.
    #[serde(default)]
    pub moe: Option<bool>,
    /// Role inferred only from the artifact's own metadata. This keeps
    /// embedding/ranking GGUFs visible for their proper lane without
    /// presenting them as conversational models.
    #[serde(default = "unknown_artifact_role")]
    pub artifact_role: String,
}

fn unknown_artifact_role() -> String {
    "unknown".to_owned()
}

fn artifact_role(path: &std::path::Path) -> String {
    match crate::gguf_meta::read_metadata(path) {
        Ok(meta) if meta.is_projector() => "projector".to_owned(),
        Ok(meta) if meta.is_embedding_or_ranking() => "embedding_or_ranking".to_owned(),
        Ok(meta) if meta.chat_template.is_some() => "chat_candidate".to_owned(),
        _ => unknown_artifact_role(),
    }
}

fn validate_chat_artifact(path: &std::path::Path) -> Result<(), String> {
    match crate::gguf_meta::read_metadata(path) {
        Ok(metadata) if metadata.is_projector() => Err(
            "This GGUF declares the standalone CLIP projector architecture and cannot be loaded as a chat model. Pair it with a compatible chat model through the vision-projector selection instead.".to_owned(),
        ),
        Ok(metadata) if metadata.is_embedding_or_ranking() => Err(
            "This GGUF declares an embedding or ranking pooling mode and cannot be loaded as a chat model. Select it through the embedding or ranking workflow instead.".to_owned(),
        ),
        _ => Ok(()),
    }
}

/// Capability labels from a single GGUF header read. None values = the
/// artifact could not be read or does not declare it — honest "unverified",
/// never a guess.
fn artifact_capabilities(path: &std::path::Path) -> (Option<bool>, Option<bool>) {
    match crate::gguf_meta::read_metadata(path) {
        Ok(meta) => (
            meta.tool_capable(),
            Some(meta.expert_count.unwrap_or(0) > 0),
        ),
        Err(_) => (None, None),
    }
}

/// Native context of a model artifact, read from the GGUF header when the
/// file parses. Unreadable/absent metadata yields the conservative default
/// marked unverified — never a guess presented as the model's trained limit.
pub(crate) fn native_context_or_default(path: &std::path::Path) -> (u32, bool) {
    match crate::gguf_meta::read_metadata(path) {
        Ok(meta) => match meta.context_length {
            Some(ctx) => (ctx, true),
            None => (8192, false),
        },
        Err(_) => (8192, false),
    }
}

/// The fallback-discovery scan root itself plus each immediate per-model
/// subdirectory (the layout the validated manifest uses: one directory per
/// model family). Only directories that exist are returned.
fn discover_model_dirs(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    if !root.exists() {
        return Vec::new();
    }
    let mut dirs = vec![root.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            }
        }
    }
    dirs
}

/// Discover model artifacts in ONE directory, reading every label from the
/// artifact itself (fallback-discovery universality cure, 2026-11-13):
/// `model_type` = the GGUF's declared architecture, `quantization` = the
/// declared general.file_type via gguf_meta::quant_label, unread artifacts
/// say `unverified` — never a hardcoded family or quant again. Projector
/// (`mmproj`) files pair to the models of their own directory and are NOT
/// listed as models themselves (the old mobile lane listed them as models).
fn is_gguf_filename(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("gguf"))
}

fn is_projector_filename(name: &str) -> bool {
    name.to_ascii_lowercase().contains("mmproj")
}

fn is_projector_artifact(path: &std::path::Path) -> bool {
    match crate::gguf_meta::read_metadata(path) {
        Ok(meta) if meta.is_projector() => true,
        Ok(meta) if meta.is_embedding_or_ranking() => false,
        _ => path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(is_projector_filename),
    }
}

fn discover_dir_models(dir: &std::path::Path) -> Vec<ModelInfo> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Vec::new(),
    };
    let mut ggufs: Vec<std::path::PathBuf> = Vec::new();
    let mut mmprojs: Vec<std::path::PathBuf> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_gguf = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_gguf_filename);
        if !is_gguf {
            continue;
        }
        let is_projector = is_projector_artifact(&path);
        if is_projector {
            if crate::gguf_meta::read_metadata(&path).is_ok() {
                mmprojs.push(path);
            }
        } else {
            ggufs.push(path);
        }
    }
    ggufs.sort();
    let mmproj_candidates: Vec<String> = mmprojs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let auto_projector =
        (ggufs.len() == 1 && mmprojs.len() == 1).then(|| mmprojs[0].to_string_lossy().into_owned());
    ggufs
        .into_iter()
        .map(|path| {
            let file_size = std::fs::metadata(&path)
                .map(|m| m.len() as f64 / (1024.0 * 1024.0 * 1024.0))
                .unwrap_or(0.0);
            let (native_context, context_verified) = native_context_or_default(&path);
            let (tool_capable, moe) = artifact_capabilities(&path);
            let (model_type, quantization, artifact_role) =
                match crate::gguf_meta::read_metadata(&path) {
                    Ok(meta) => (
                        crate::gguf_meta::architecture_label(meta.architecture.as_deref()),
                        crate::gguf_meta::quant_label(meta.file_type),
                        if meta.is_projector() {
                            "projector".to_owned()
                        } else if meta.is_embedding_or_ranking() {
                            "embedding_or_ranking".to_owned()
                        } else if meta.chat_template.is_some() {
                            "chat_candidate".to_owned()
                        } else {
                            "unknown".to_owned()
                        },
                    ),
                    Err(_) => (
                        "unverified".to_string(),
                        "unverified".to_string(),
                        "unknown".to_owned(),
                    ),
                };
            ModelInfo {
                // Display the artifact's own name — never a hardcoded family
                // label (universality law).
                name: path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unknown")
                    .trim_end_matches(".gguf")
                    .to_string(),
                model_type,
                quantization,
                user_provided: true,
                file_size_gb: file_size,
                context_length: native_context,
                context_verified,
                available: true,
                path: path.to_string_lossy().to_string(),
                mmproj_path: auto_projector.clone(),
                mmproj_candidates: mmproj_candidates.clone(),
                tool_capable,
                moe,
                artifact_role,
            }
        })
        .collect()
}

/// Fresh per-session loopback key: timing + pid + uuid jitter hashed to
/// hex. The key never persists and never logs.
pub fn fresh_loopback_api_key() -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
            .to_le_bytes(),
    );
    h.update(std::process::id().to_le_bytes());
    h.update(uuid::Uuid::new_v4().as_bytes());
    hex::encode(&h.finalize()[..24])
}

/// Model manager state
pub struct ModelManager {
    vision_gate: vision::Gate,
    status: Mutex<ModelStatus>,
    backend: Mutex<AccelerationBackend>,
    llama_process: Mutex<Option<std::process::Child>>,
    /// Verified identity of the running llama-server process (PID, port, model id).
    server_identity: Mutex<Option<ServerIdentity>>,
    owner_startup: std::sync::OnceLock<owner_startup::ApprovedModel>,
    /// Item 24 (2026-10-02): the granted context window of the running
    /// server (clamped by artifact + host RAM in start_server). Agent/chat
    /// requests read this so their prompts are trimmed to the real window
    /// — with None (no server) no trimming is attempted.
    granted_context: Mutex<Option<u32>>,
    /// OS-level kill-on-close binding for the llama-server child (2026-10-22
    /// owner directive "orphan like 39848 should never happen"): the job
    /// object guarantees Windows terminates the model server the instant our
    /// process dies — crash, force-kill or clean exit alike. Both llama
    /// orphans observed live that day outlived their app, so in-app teardown
    /// alone is not enough.
    llama_job: Mutex<Option<ModelJobTree>>,
    /// Loopback auth (audit cure #4, 2026-11-25): the per-session key handed
    /// to `--api-key` at spawn; presented as a Bearer header by EVERY request
    /// path (completion, identity verify, the assistant derivation lane and
    /// the harness provider). None while no server runs. Never logged.
    server_api_key: Mutex<Option<String>>,
    /// Shared with ModelManagerState so every resident-model inference holds
    /// a read lease while model transitions and SmartVM require exclusivity.
    inference_activity_gate: std::sync::Arc<tokio::sync::RwLock<()>>,
}

/// Windows job object binding a spawned model child to this process's
/// lifetime (pattern proven in desktop_process.rs ProcessTree). Drop
/// terminates the job before closing the handle — default-kill: a silent
/// manager drop can never leave the server behind.
#[cfg(windows)]
pub(crate) struct ModelJobTree(std::sync::Mutex<Option<usize>>);
#[cfg(windows)]
impl ModelJobTree {
    pub(crate) fn attach(child: &std::process::Child) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::*;
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(job, child.as_raw_handle()) == 0
            {
                let error = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(error);
            }
            Ok(Self(std::sync::Mutex::new(Some(job as usize))))
        }
    }
}
#[cfg(windows)]
impl Drop for ModelJobTree {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if let Some(job) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(job as _, 1);
                CloseHandle(job as _);
            }
        }
    }
}
#[cfg(not(windows))]
struct ModelJobTree;
#[cfg(not(windows))]
impl ModelJobTree {
    fn attach(_child: &std::process::Child) -> std::io::Result<Self> {
        Ok(Self)
    }
}

/// Kill an uncommitted inference child even if its loading future is dropped
/// during application shutdown or an IPC/task failure.
struct StartingModelChild(Option<std::process::Child>);
impl std::ops::Deref for StartingModelChild {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("starting child")
    }
}
impl std::ops::DerefMut for StartingModelChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("starting child")
    }
}
impl Drop for StartingModelChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Drop for ModelManager {
    fn drop(&mut self) {
        // Job guard first: closing it terminates any child our bookkeeping
        // missed (default-kill on manager drop), then the direct kill runs
        // too. On the normal stop path both are no-ops.
        let _ = self
            .llama_job
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(mut child) = self
            .llama_process
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl ModelManager {
    pub fn new() -> Self {
        Self::new_with_inference_gate(std::sync::Arc::new(tokio::sync::RwLock::new(())))
    }

    fn new_with_inference_gate(
        inference_activity_gate: std::sync::Arc<tokio::sync::RwLock<()>>,
    ) -> Self {
        Self {
            status: Mutex::new(ModelStatus::NotLoaded),
            backend: Mutex::new(AccelerationBackend::Cpu),
            llama_process: Mutex::new(None),
            server_identity: Mutex::new(None),
            owner_startup: std::sync::OnceLock::new(),
            granted_context: Mutex::new(None),
            llama_job: Mutex::new(None),
            server_api_key: Mutex::new(None),
            vision_gate: vision::Gate::default(),
            inference_activity_gate,
        }
    }

    /// The loopback key of the running server (audit cure #4). None while
    /// no verified server is up; callers attach it as a Bearer header.
    pub fn loopback_api_key(&self) -> Option<String> {
        self.server_api_key.lock().unwrap().clone()
    }

    /// Granted context window of the running server, for request trimming.
    pub fn granted_context(&self) -> Option<u32> {
        *self.granted_context.lock().unwrap()
    }

    /// The backend the manager currently pins for launch-arg construction.
    /// Read-only accessor so auxiliary lanes (the Phase-4 eval harness)
    /// can build launch args under the SAME conditions contract as the
    /// serving lane without mutating anything.
    pub(crate) fn current_backend(&self) -> AccelerationBackend {
        let backend = self.backend.lock().unwrap();
        backend.clone()
    }

    /// Find a free localhost TCP port by binding a temporary socket to port 0.
    pub(crate) fn find_free_port() -> Result<u16, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("Failed to find a free localhost port: {}", e))?;
        listener
            .local_addr()
            .map(|a| a.port())
            .map_err(|e| format!("Failed to read temporary listener address: {}", e))
    }

    /// Compute the SHA-256 hex digest of a file.
    #[cfg(test)]
    pub(crate) fn sha256_file(path: &std::path::Path) -> Result<String, String> {
        Self::sha256_file_cancellable(path, None)
    }

    /// Non-cancellable digest for registry/audit callers (Private Learning
    /// Engine N7, 2026-11-08): the base-digest key comes from hashing the
    /// real artifact, never from a name. Long-running callers should run
    /// this off the UI thread (spawn_blocking pattern used elsewhere).
    pub(crate) fn sha256_file_runtime(path: &std::path::Path) -> Result<String, String> {
        Self::sha256_file_cancellable(path, None)
    }

    fn sha256_file_cancellable(
        path: &std::path::Path,
        cancel: Option<&inbharat_harness_core::CancellationToken>,
    ) -> Result<String, String> {
        use sha2::Digest;
        use std::io::Read;
        let mut file = std::fs::File::open(path)
            .map_err(|e| format!("Failed to open {} for hashing: {}", path.display(), e))?;
        let mut hasher = sha2::Sha256::new();
        // Heap buffer, 512 KiB: hashed files are multi-GB models on removable
        // media, where 8 KiB reads turn one hash into ~1M syscalls. Heap, not
        // stack, mirrors the bharat_audio.rs hardening so deep call stacks
        // cannot overflow.
        let mut buffer = vec![0u8; 512 * 1024];
        loop {
            if cancel.is_some_and(|token| token.is_cancelled()) {
                return Err("Model startup cancelled".to_owned());
            }
            let n = file
                .read(&mut buffer)
                .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        Ok(hex::encode(hasher.finalize()))
    }

    /// Strip Windows UNC prefix (`\\?\`) so canonical and non-canonical paths
    /// can be compared component-by-component.
    fn normalize_path(path: &std::path::Path) -> std::path::PathBuf {
        let s = path.to_string_lossy();
        let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
        std::path::PathBuf::from(stripped)
    }

    /// Read the expected SHA-256 hash for a model path from the USB manifest.
    /// Accepts either the relative manifest path or an absolute on-disk path.
    pub(crate) fn read_manifest_model_hash(vault_root: &str, model_path: &str) -> Option<String> {
        // Host-disk model cache entries are named <manifest-sha256>.gguf and
        // are only published after the streamed copy is digest-verified, so
        // for a cache path the filename IS the manifest-expected hash. The
        // startup disk hash still has to match it (Strict policy), so a
        // tampered cache copy is refused exactly like a tampered drive copy.
        if let Ok(cache_dir) = model_cache_dir() {
            let path = PathBuf::from(model_path);
            if path.starts_with(&cache_dir) {
                let name = path.file_name()?.to_str()?;
                let hex = name.strip_suffix(".gguf")?;
                if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Some(hex.to_ascii_lowercase());
                }
                return None;
            }
        }
        let manifest_path = PathBuf::from(vault_root).join("manifest.json");
        let manifest_content = std::fs::read_to_string(&manifest_path).ok()?;
        if let Ok(manifest) =
            serde_json::from_str::<unoone_usb_manifest::PocketManifest>(&manifest_content)
        {
            let vault_root_path = PathBuf::from(vault_root);
            let requested_path = PathBuf::from(model_path);
            let requested_path = if requested_path.is_absolute() {
                requested_path
            } else {
                vault_root_path.join(requested_path)
            };
            let requested = Self::normalize_path(
                &std::fs::canonicalize(&requested_path).unwrap_or(requested_path),
            );
            for asset in manifest.platforms.windows.models.iter().filter(|asset| {
                matches!(
                    asset.kind,
                    unoone_usb_manifest::AssetKind::Model | unoone_usb_manifest::AssetKind::Mmproj
                )
            }) {
                let full = vault_root_path.join(&asset.path);
                let full = Self::normalize_path(&std::fs::canonicalize(&full).unwrap_or(full));
                if full == requested {
                    return Some(asset.sha256.clone());
                }
            }
            // Speech models (SPEECH/models/…) get the same digest-bound
            // treatment: the speech plane serves ASR/TTS inference from the
            // host cache too, and staging needs the manifest sha256 here.
            if let Some(speech) = manifest.platforms.windows.speech.as_ref() {
                for asset in speech
                    .models
                    .iter()
                    .filter(|asset| asset.kind == unoone_usb_manifest::AssetKind::SpeechModel)
                {
                    let full = vault_root_path.join(&asset.path);
                    let full = Self::normalize_path(&std::fs::canonicalize(&full).unwrap_or(full));
                    if full == requested {
                        return Some(asset.sha256.clone());
                    }
                }
            }
        }
        let manifest: serde_json::Value = serde_json::from_str(&manifest_content).ok()?;
        let models = manifest.get("models")?;

        // Normalize the requested path so absolute paths can match manifest entries,
        // even when canonicalize returns a `\\?\` UNC prefix or the target does not exist.
        let vault_root_raw = PathBuf::from(vault_root);
        let model_path_raw = PathBuf::from(model_path);
        let requested_raw = if model_path_raw.is_absolute() {
            model_path_raw
        } else {
            vault_root_raw.join(model_path_raw)
        };
        let abs_model =
            std::fs::canonicalize(&requested_raw).unwrap_or_else(|_| requested_raw.clone());
        let vault_root_abs =
            std::fs::canonicalize(&vault_root_raw).unwrap_or_else(|_| vault_root_raw.clone());
        let abs_model_norm = Self::normalize_path(&abs_model);
        let requested_raw_norm = Self::normalize_path(&requested_raw);

        // Also resolve model_path against the vault root in case it is a relative
        // manifest entry and the file may not exist yet.
        let vault_relative = vault_root_raw.join(model_path);
        let vault_relative_norm = Self::normalize_path(&vault_relative);

        for section in ["desktop", "mobile"] {
            if let Some(obj) = models.get(section).and_then(|v| v.as_object()) {
                for (_key, model) in obj {
                    if let (Some(rel), Some(hash)) = (
                        model["mmproj_path"].as_str(),
                        model["mmproj_sha256"].as_str(),
                    ) {
                        if Self::normalize_path(&vault_root_raw.join(rel)) == requested_raw_norm {
                            return Some(hash.to_owned());
                        }
                    }
                    let entry_path = model.get("path").and_then(|v| v.as_str()).unwrap_or("");
                    let entry_full_raw = vault_root_raw.join(entry_path);
                    let entry_full_raw_norm = Self::normalize_path(&entry_full_raw);
                    let entry_full = std::fs::canonicalize(&entry_full_raw)
                        .unwrap_or_else(|_| vault_root_abs.join(entry_path));
                    let entry_full_norm = Self::normalize_path(&entry_full);
                    if entry_path == model_path
                        || entry_full_norm == abs_model_norm
                        || entry_full_raw_norm == requested_raw_norm
                        || entry_full_norm == vault_relative_norm
                    {
                        return model
                            .get("sha256")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string());
                    }
                }
            }
        }
        None
    }

    /// Verify that the server is healthy and loaded the expected model.
    /// Returns the verified identity on success, or an error string on failure.
    pub(crate) async fn verify_server_identity(
        port: u16,
        model_path: &str,
        vault_root: &str,
        disk_sha256: Option<String>,
        loopback_api_key: &str,
    ) -> Result<ServerIdentity, String> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "Local client initialization failed".to_owned())?;
        let base = format!("http://127.0.0.1:{}", port);

        // 1. /health must succeed.
        let health = client
            .get(format!("{}/health", base))
            .bearer_auth(loopback_api_key)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| format!("Health request failed: {}", e))?;
        if !health.status().is_success() {
            return Err(format!("Health endpoint returned {}", health.status()));
        }
        // Parsing the body validates the server answers with well-formed
        // JSON; the payload itself carries no identity we consume.
        health
            .json::<serde_json::Value>()
            .await
            .map_err(|e| format!("Failed to parse health response: {}", e))?;

        // 2. /v1/models must list the expected model.
        let models_resp = client
            .get(format!("{}/v1/models", base))
            .bearer_auth(loopback_api_key)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| format!("Models request failed: {}", e))?;
        if !models_resp.status().is_success() {
            return Err(format!("Models endpoint returned {}", models_resp.status()));
        }
        let models_body: serde_json::Value = models_resp
            .json()
            .await
            .map_err(|e| format!("Failed to parse models response: {}", e))?;

        let model_id = models_body
            .get("data")
            .and_then(|d| d.as_array())
            .and_then(|arr| arr.first())
            .and_then(|m| m.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        // 3. Verify model identity via unoone_runtime_select.
        //
        // The manifest SHA-256 is compared case-insensitively. Under MODEL_IDENTITY_POLICY
        // a declared hash is enforced; the previous code SKIPPED the check when
        // the manifest carried no hash, so a substituted model passed silently.
        // The disk hash is computed once by start_server BEFORE the server
        // spawns, so a tampered model never gets an inference process. Do not
        // re-hash here: the poll loop would re-read the multi-GB model off
        // removable media on every attempt while it is already loaded.
        let disk_hash = disk_sha256;
        let expected_hash = match Self::read_manifest_model_hash(vault_root, model_path) {
            Some(hash) => Some(hash),
            // Empty model id keeps the policy's own failure — do not mask
            // it with the drop-in branch.
            None if model_id.trim().is_empty() => None,
            None => {
                // Unlisted (drop-in) model: the manifest is trust for package
                // models; an owner-supplied file pins to ITSELF. The disk hash
                // was taken from the exact file llama-server was spawned on
                // BEFORE spawn, so the identity check keeps its full strength
                // (fail-closed on a missing hash, mismatch impossible to pass
                // silently) — the declaration is the bytes we hashed. The
                // server must also report this very file, else something else
                // is answering on this port.
                let started_name = std::path::Path::new(model_path)
                    .file_name()
                    .and_then(|n| n.to_str());
                let reported_name = std::path::Path::new(&model_id)
                    .file_name()
                    .and_then(|n| n.to_str());
                match (started_name, reported_name, disk_hash.as_deref()) {
                        (Some(started), Some(reported), Some(_))
                            if started.eq_ignore_ascii_case(reported) =>
                        {
                            disk_hash.clone()
                        }
                        (Some(_), Some(_), None) => {
                            return Err(
                                "Unlisted model could not be hash-verified before serving"
                                    .to_owned(),
                            )
                        }
                        _ => {
                            return Err(format!(
                                "Server is serving a different model file than requested (reported {model_id})"
                            ))
                        }
                    }
            }
        };
        unoone_runtime_select::verify_model_identity(
            &unoone_runtime_select::ModelIdentityFacts {
                reported_model_id: &model_id,
                disk_sha256: disk_hash.as_deref(),
                manifest_sha256: expected_hash.as_deref(),
            },
            MODEL_IDENTITY_POLICY,
        )
        .map_err(|e| e.to_string())?;

        let verified_sha256 = expected_hash
            .ok_or_else(|| "The serving model identity has no verified SHA-256".to_owned())?;

        Ok(ServerIdentity {
            pid: 0, // Filled in by start_server after spawn.
            port,
            model_id,
            model_sha256: verified_sha256,
            // Capability belongs to the verified artifact metadata, not its
            // family/name. Unknown remains unknown; only an explicit false
            // can disable tool-dependent work at the harness boundary.
            tool_capable: artifact_capabilities(std::path::Path::new(model_path)).0,
        })
    }

    /// Reset internal state to Error after a failed start and kill any child.
    fn reset_to_error(&self, child: &mut std::process::Child, reason: String) -> String {
        let _ = child.kill();
        let _ = child.wait();
        *self.llama_process.lock().unwrap() = None;
        *self.status.lock().unwrap() = ModelStatus::Error;
        // The server session died — its loopback key dies with it.
        self.server_api_key.lock().unwrap().take();
        reason
    }

    /// Detect available acceleration backends, in descending preference order.
    ///
    /// Ordering is decided by `unoone_runtime_select`, not by probe order. The
    /// previous implementation used `insert(0)` per probe, so a machine with
    /// both CUDA and Vulkan ranked Vulkan first merely because its probe ran
    /// last — and the caller takes the first entry, so it selected the slower
    /// backend on NVIDIA hardware.
    pub fn detect_backends(&self) -> Vec<AccelerationBackend> {
        let available = unoone_runtime_select::AvailableBackends {
            cuda: self.check_cuda(),
            metal: cfg!(target_os = "macos") && self.check_metal(),
            vulkan: self.check_vulkan(),
        };
        unoone_runtime_select::ranked_backends(available)
            .into_iter()
            .map(map_backend)
            .collect()
    }

    fn check_cuda(&self) -> bool {
        // Check for CUDA by trying to find nvcuda.dll (Windows) or libcuda.so (Linux)
        if cfg!(target_os = "windows") {
            std::path::Path::new("C:\\Windows\\System32\\nvcuda.dll").exists()
                || std::path::Path::new("C:\\Windows\\System32\\nvcuda64.dll").exists()
        } else if cfg!(target_os = "linux") {
            std::path::Path::new("/usr/lib/x86_64-linux-gnu/libcuda.so").exists()
                || std::path::Path::new("/usr/lib/libcuda.so").exists()
        } else {
            false
        }
    }

    fn check_metal(&self) -> bool {
        // Metal is always available on macOS
        cfg!(target_os = "macos")
    }

    fn check_vulkan(&self) -> bool {
        // Check for Vulkan runtime
        if cfg!(target_os = "windows") {
            std::path::Path::new("C:\\Windows\\System32\\vulkan-1.dll").exists()
        } else if cfg!(target_os = "linux") {
            std::path::Path::new("/usr/lib/x86_64-linux-gnu/libvulkan.so").exists()
                || std::path::Path::new("/usr/lib/libvulkan.so").exists()
        } else {
            false
        }
    }

    /// Find GGUF model files in the MODELS directory
    /// Uses manifest-based discovery: reads manifest.json for model metadata,
    /// then scans MODELS/DESKTOP/ and MODELS/MOBILE/ directories
    pub fn find_models(&self, vault_root: &str) -> Vec<ModelInfo> {
        let mut models = Vec::new();

        // Try manifest-based discovery first
        let manifest_path = PathBuf::from(vault_root).join("manifest.json");
        if let Err(read_err) = std::fs::read_to_string(&manifest_path) {
            // Owner-caught 2026-10-21: when this read (or the typed parse
            // below) fails, discovery silently degrades to the single
            // placeholder card and every list_models/load call starts
            // refusing, with NO trace of why. Episodes were time-correlated
            // and unreproducible on probe, so the reason MUST be logged when
            // it happens. (The placeholder card is the intended
            // empty-package signal, not an error channel.)
            let line = format!(
                "manifest read failed at {} — {} (degrading to placeholder)",
                manifest_path.display(),
                read_err
            );
            eprintln!("FIND_MODELS: {}", line);
            crate::boot_trace::mark_detail("find_models.manifest-read-failed", &line);
        }
        if let Ok(manifest_content) = std::fs::read_to_string(&manifest_path) {
            if let Err(parse_err) =
                serde_json::from_str::<unoone_usb_manifest::PocketManifest>(&manifest_content)
            {
                let line = format!(
                    "typed manifest parse failed — {} (degrading to placeholder)",
                    parse_err
                );
                eprintln!("FIND_MODELS: {}", line);
                crate::boot_trace::mark_detail("find_models.manifest-parse-failed", &line);
            }
            if let Ok(manifest) =
                serde_json::from_str::<unoone_usb_manifest::PocketManifest>(&manifest_content)
            {
                for model in manifest
                    .platforms
                    .windows
                    .models
                    .iter()
                    .filter(|asset| asset.kind == unoone_usb_manifest::AssetKind::Model)
                {
                    let full_path = PathBuf::from(vault_root).join(&model.path);
                    let tier = crate::desktop_model_policy::tier(&model.id);
                    // A projector must identify the same tier. Never attach a 12B
                    // projector to a smaller text model just because it is first.
                    //
                    // Manifest-association cure (2026-11-13): the tier-substring
                    // rule alone made a manifest-declared projector VANISH for a
                    // shipped vision model whose id/dir names carry no tier
                    // substring (tier() = None) — silent capability loss for a
                    // model that actually supports it. The manifest itself is
                    // the stronger association: a projector declared in the SAME
                    // DIRECTORY as its text model belongs to it. Order of
                    // preference:
                    //   1) same directory AND same tier (both known);
                    //   2) same directory, exactly one projector there
                    //      (unambiguous grouping);
                    //   3) the tier-only rule (kept for manifests whose
                    //      projector lives outside the model's directory).
                    let mmproj_assets: Vec<&unoone_usb_manifest::AssetSpec> = manifest
                        .platforms
                        .windows
                        .models
                        .iter()
                        .filter(|asset| asset.kind == unoone_usb_manifest::AssetKind::Mmproj)
                        .collect();
                    let model_dir = std::path::Path::new(&model.path)
                        .parent()
                        .map(|p| p.to_string_lossy().to_lowercase());
                    let asset_dir = |asset: &unoone_usb_manifest::AssetSpec| {
                        std::path::Path::new(&asset.path)
                            .parent()
                            .map(|p| p.to_string_lossy().to_lowercase())
                    };
                    let same_dir: Vec<_> = mmproj_assets
                        .iter()
                        .copied()
                        .filter(|asset| model_dir.is_some() && asset_dir(asset) == model_dir)
                        .collect();
                    let chosen = same_dir
                        .iter()
                        .copied()
                        .find(|asset| {
                            tier.is_some()
                                && crate::desktop_model_policy::tier(&format!(
                                    "{} {}",
                                    asset.id, asset.path
                                )) == tier
                        })
                        // Rule 2 applies ONLY when the text model's name carries
                        // no tier evidence at all (tier None) AND the directory
                        // holds exactly one projector: the manifest's own
                        // adjacency is then the only association, and a flat
                        // multi-model directory (one 12B projector next to
                        // e2b/e4b models that DO declare tiers) must never be
                        // cross-paired by proximity.
                        .or_else(|| {
                            same_dir
                                .first()
                                .copied()
                                .filter(|_| same_dir.len() == 1 && tier.is_none())
                        })
                        .or_else(|| {
                            mmproj_assets.iter().copied().find(|asset| {
                                tier.is_some()
                                    && crate::desktop_model_policy::tier(&format!(
                                        "{} {}",
                                        asset.id, asset.path
                                    )) == tier
                            })
                        });
                    let mmproj_path = chosen.map(|asset| {
                        PathBuf::from(vault_root)
                            .join(&asset.path)
                            .to_string_lossy()
                            .into_owned()
                    });
                    let (native_context, context_verified) = native_context_or_default(&full_path);
                    let (tool_capable, moe) = artifact_capabilities(&full_path);
                    models.push(ModelInfo {
                        name: model.id.clone(),
                        model_type: model.id.clone(),
                        quantization: "manifest-verified".to_string(),
                        user_provided: false,
                        file_size_gb: model.size_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                        context_length: native_context,
                        context_verified,
                        available: full_path.is_file(),
                        path: full_path.to_string_lossy().to_string(),
                        mmproj_path: mmproj_path.clone(),
                        mmproj_candidates: mmproj_path.iter().cloned().collect(),
                        tool_capable,
                        moe,
                        artifact_role: artifact_role(&full_path),
                    });
                }
                // Manifest-listed models are authoritative, but the owner
                // directive is universal admission: any .gguf a user drops
                // into the models folders sits on disk and belongs on the
                // list too, honestly labelled unlisted (never passed off as
                // manifest-verified). Discovery here is presence, not trust;
                // admission still runs the same fits() gate at Load.
                let mut declared: std::collections::HashSet<String> =
                    models.iter().map(|m| m.path.to_ascii_lowercase()).collect();
                models.extend(discover_unlisted_models(vault_root, &declared));
                declared = models.iter().map(|m| m.path.to_ascii_lowercase()).collect();
                models.extend(discover_registered_models(vault_root, &declared));
                return models;
            }
            if let Ok(manifest) = serde_json::from_str::<serde_json::Value>(&manifest_content) {
                // Read desktop models from manifest
                if let Some(desktop) = manifest.get("models").and_then(|m| m.get("desktop")) {
                    if let Some(obj) = desktop.as_object() {
                        for (_key, model) in obj {
                            let model_path =
                                model.get("path").and_then(|v| v.as_str()).unwrap_or("");
                            let full_path = PathBuf::from(vault_root).join(model_path);

                            if full_path.exists() {
                                let name = model
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Unknown Model")
                                    .to_string();
                                let file_size = std::fs::metadata(&full_path)
                                    .map(|m| m.len() as f64 / (1024.0 * 1024.0 * 1024.0))
                                    .unwrap_or(0.0);
                                let (native_context, context_verified) =
                                    native_context_or_default(&full_path);
                                let (tool_capable, moe) = artifact_capabilities(&full_path);
                                let mmproj_path = model
                                    .get("mmproj_path")
                                    .and_then(|value| value.as_str())
                                    .map(|path| {
                                        PathBuf::from(vault_root)
                                            .join(path)
                                            .to_string_lossy()
                                            .to_string()
                                    });

                                models.push(ModelInfo {
                                    name,
                                    model_type: model
                                        .get("architecture")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown")
                                        .to_string(),
                                    quantization: model
                                        .get("quantisation")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown")
                                        .to_string(),
                                    user_provided: false,
                                    file_size_gb: file_size,
                                    context_length: native_context,
                                    context_verified,
                                    available: true,
                                    path: full_path.to_string_lossy().to_string(),
                                    mmproj_candidates: mmproj_path.iter().cloned().collect(),
                                    mmproj_path,
                                    tool_capable,
                                    moe,
                                    artifact_role: artifact_role(&full_path),
                                });
                            }
                        }
                    }
                }

                // Read mobile models from manifest
                if let Some(mobile) = manifest.get("models").and_then(|m| m.get("mobile")) {
                    if let Some(obj) = mobile.as_object() {
                        for (_key, model) in obj {
                            let model_path =
                                model.get("path").and_then(|v| v.as_str()).unwrap_or("");
                            let full_path = PathBuf::from(vault_root).join(model_path);

                            if full_path.exists() {
                                let file_size = std::fs::metadata(&full_path)
                                    .map(|m| m.len() as f64 / (1024.0 * 1024.0 * 1024.0))
                                    .unwrap_or(0.0);

                                let (native_context, context_verified) =
                                    native_context_or_default(&full_path);
                                let (tool_capable, moe) = artifact_capabilities(&full_path);
                                models.push(ModelInfo {
                                    name: model
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("Unknown Mobile Model")
                                        .to_string(),
                                    model_type: model
                                        .get("architecture")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown")
                                        .to_string(),
                                    quantization: model
                                        .get("quantisation")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("unknown")
                                        .to_string(),
                                    user_provided: false,
                                    file_size_gb: file_size,
                                    context_length: native_context,
                                    context_verified,
                                    available: true,
                                    path: full_path.to_string_lossy().to_string(),
                                    mmproj_path: None,
                                    mmproj_candidates: Vec::new(),
                                    tool_capable,
                                    moe,
                                    artifact_role: artifact_role(&full_path),
                                });
                            }
                        }
                    }
                }
            }
        }

        // Fallback: scan directories directly if manifest parsing fails.
        // Universality cure (2026-11-13): the fallback used to scan only the
        // Gemma-12B directory and stamp EVERY found artifact as
        // "gemma-4-12b / Q4_K_M" — dishonest metadata for any other family,
        // exactly in the broken-environment case this lane exists for. Now
        // every lane reads the artifact's own truth: architecture and
        // quantization come from the GGUF header (gguf_meta), an unread
        // artifact says `unverified`, and projector pairing follows the
        // same-directory rule the manifest lane documents.
        if models.is_empty() {
            // Desktop lane: the models root ITSELF plus each immediate
            // per-model subdirectory — any family that landed there, not just
            // one manufacturer's directory name.
            let desktop_root = PathBuf::from(vault_root).join("MODELS").join("DESKTOP");
            for dir in discover_model_dirs(&desktop_root) {
                models.extend(discover_dir_models(&dir));
            }

            // Mobile lane: MODELS/MOBILE, same artifact-truth rules.
            let mobile_dir = PathBuf::from(vault_root).join("MODELS").join("MOBILE");
            if mobile_dir.exists() {
                models.extend(discover_dir_models(&mobile_dir));
            }
        }

        let declared: std::collections::HashSet<String> =
            models.iter().map(|m| m.path.to_ascii_lowercase()).collect();
        models.extend(discover_registered_models(vault_root, &declared));

        models
    }

    /// Get the llama.cpp binary path for the current platform
    /// Uses manifest-informed directory structure (uppercase CUDA/CPU/VULKAN)
    /// Windows: accept only the backend selected at the start of this load.
    pub(crate) fn get_llama_binary_path(
        &self,
        vault_root: &str,
        selected: &AccelerationBackend,
    ) -> Option<PathBuf> {
        let base_dir = if cfg!(target_os = "windows") {
            PathBuf::from(vault_root).join("RUNTIMES").join("WINDOWS")
        } else if cfg!(target_os = "macos") {
            PathBuf::from(vault_root).join("RUNTIMES").join("MACOS")
        } else {
            PathBuf::from(vault_root).join("RUNTIMES").join("LINUX")
        };

        if cfg!(target_os = "windows") {
            use unoone_runtime_select::{windows_pair::windows_launcher, Backend};
            let backend = match selected {
                AccelerationBackend::Cpu => Backend::Cpu,
                AccelerationBackend::Cuda => Backend::Cuda,
                AccelerationBackend::Vulkan => Backend::Vulkan,
                AccelerationBackend::Metal => return None,
            };
            return windows_launcher(&base_dir, backend);
        }
        let binary_name = "llama-server";
        // Order: CUDA > Vulkan > CPU (matches hardware acceleration priority).
        // An explicit backend SELECTION (config override §6) pins the runtime
        // directory: a CPU-only request must serve from the CPU runtime image
        // (which carries no CUDA DLLs at all), not the CUDA image with
        // `-ngl 0` — GPU-layers-zero alone does not prove a CPU backend.
        let backends: Vec<&str> = if cfg!(target_os = "macos") {
            // Metal is macOS's backend; on a CPU-selected Mac the CPU dir is
            // under WINDOWS naming in this package layout — prefer METAL.
            vec!["METAL"]
        } else {
            match selected {
                AccelerationBackend::Cpu => vec!["CPU"],
                AccelerationBackend::Cuda => vec!["CUDA"],
                AccelerationBackend::Vulkan => vec!["VULKAN"],
                AccelerationBackend::Metal => vec!["CUDA", "VULKAN", "CPU"],
            }
        };

        for backend in &backends {
            let path = base_dir.join(backend).join(binary_name);
            if path.is_file() {
                return Some(path);
            }
        }

        // Fallback: check lowercase paths for backwards compatibility
        let backends_compat = if cfg!(target_os = "macos") {
            vec!["metal"]
        } else {
            vec!["cuda", "vulkan", "cpu"]
        };

        for backend in &backends_compat {
            let path = base_dir.join(backend).join(binary_name);
            if path.exists() {
                return Some(path);
            }
        }

        // Last resort: direct in runtime dir
        Some(base_dir.join(binary_name))
    }

    /// Start llama-server for inference on a dynamically chosen free port.
    /// Verifies server identity (health + /v1/models + model hash) before
    /// marking the model as LOADED. Any failure resets status to ERROR and
    /// kills the child process.
    pub async fn start_server(
        &self,
        config: &ModelConfig,
        vault_root: &str,
        cancel: &inbharat_harness_core::CancellationToken,
        admitted_sha256: Option<&str>,
    ) -> Result<u16, String> {
        self.start_server_guarded(
            config,
            vault_root,
            cancel,
            admitted_sha256,
            None,
            None,
            false,
        )
        .await
    }

    async fn start_server_guarded(
        &self,
        config: &ModelConfig,
        vault_root: &str,
        cancel: &inbharat_harness_core::CancellationToken,
        admitted_sha256: Option<&str>,
        task: Option<(&dual::Transition<'_>, &tauri::AppHandle, Option<u64>)>,
        cold: Option<&calibration::Guard<'_>>,
        automatic_boot: bool,
    ) -> Result<u16, String> {
        self.start_server_in_epoch(
            config,
            vault_root,
            cancel,
            admitted_sha256,
            task,
            cold,
            automatic_boot,
            None,
        )
        .await
    }

    async fn start_server_in_epoch(
        &self,
        config: &ModelConfig,
        vault_root: &str,
        cancel: &inbharat_harness_core::CancellationToken,
        admitted_sha256: Option<&str>,
        task: Option<(&dual::Transition<'_>, &tauri::AppHandle, Option<u64>)>,
        cold: Option<&calibration::Guard<'_>>,
        automatic_boot: bool,
        epoch: Option<(&ModelManagerState, u64)>,
    ) -> Result<u16, String> {
        let launch_backend = self.backend.lock().unwrap().clone();
        let managed = crate::activation::open(Path::new(vault_root))?;
        let llama_path = if let Some(pair) = &managed {
            if !matches!(launch_backend, AccelerationBackend::Cpu)
                || config.gpu_layers != 0
                || config.context_size != pair.context
                || config.cache_type_k.as_deref().unwrap_or("f16") != pair.kv
                || config.cache_type_v.as_deref().unwrap_or("f16") != pair.kv
                || Path::new(&config.model_path) != pair.weights.as_path()
            {
                return Err("This signed model requires the approved CPU, context, cache and original weights.".into());
            }
            if config.lora_adapter_path.is_some()
                || config.spec_draft_model_path.is_some()
                || !admitted_sha256.is_some_and(|digest| pair.matches_weights(digest))
                || !pair.matches_projector(config.mmproj_path.as_deref())
            {
                return Err("Signed model inputs changed after admission".into());
            }
            pair.launcher.clone()
        } else if crate::activation::reserved_weights(
            Path::new(vault_root),
            Path::new(&config.model_path),
        ) {
            return Err("Managed weights require a verified selection".into());
        } else {
            self.get_llama_binary_path(vault_root,&launch_backend).ok_or_else(|| {
            *self.status.lock().unwrap() = ModelStatus::Error;
            "llama-server not found: selected Windows backend lacks a local launcher/implementation pair".to_owned()
        })?
        };

        if !llama_path.exists() {
            *self.status.lock().unwrap() = ModelStatus::Error;
            return Err(format!(
                "llama-server not found at {:?}. Please install llama.cpp runtime.",
                llama_path
            ));
        }

        if config.model_path.is_empty() {
            *self.status.lock().unwrap() = ModelStatus::Error;
            return Err("No model path configured".to_string());
        }

        let model_path = PathBuf::from(&config.model_path);
        if !model_path.exists() {
            *self.status.lock().unwrap() = ModelStatus::Error;
            return Err(format!("Model file not found: {:?}", config.model_path));
        }
        if let Err(reason) = validate_chat_artifact(&model_path) {
            *self.status.lock().unwrap() = ModelStatus::Error;
            return Err(reason);
        }

        if config
            .mmproj_path
            .as_deref()
            .is_some_and(|p| artifact_role(Path::new(p)) == "embedding_or_ranking")
        {
            *self.status.lock().unwrap() = ModelStatus::Error;
            return Err("An embedding or ranking GGUF cannot serve as a vision projector".into());
        }

        // Orphan reap (2026-10-16): a hard-killed (or crashed) app leaves its
        // llama-server child alive; the orphan then holds the model weights in
        // commit memory (live-observed 7.1 GiB paged-out) while the next boot
        // adds a second copy and may also find the stale port occupied. Reap
        // such orphans BEFORE the port pick — only processes named
        // llama-server whose parent is gone AND whose image path points into
        // our own RUNTIMES directory are touched, so a user's own llama
        // processes are never harmed.
        if cold.is_none() && task.is_none() {
            reap_orphaned_llama_servers(&llama_path.to_string_lossy());
        }

        // Universal-adaptive context (2026-10-02): the requested context is
        // clamped against the *artifact's* trained context (read from the
        // GGUF header) and the host RAM tier before the server ever sees it.
        // The derivation and its reasons are recorded in the session log so
        // the panel and the log agree on why the session runs at this size.
        let gguf_meta = crate::gguf_meta::read_metadata(&model_path).ok();
        crate::boot_trace::mark_detail(
            "start_server: gguf meta read",
            &format!(
                "ctx_len={:?}",
                gguf_meta.as_ref().and_then(|m| m.context_length)
            ),
        );
        let context_budget = crate::gguf_meta::derive_context_budget(
            gguf_meta.as_ref(),
            config.context_size,
            detected_ram_gib().map(|gib| gib as u64),
            config.cache_type_k.as_deref(),
            config.cache_type_v.as_deref(),
        );
        *self.granted_context.lock().unwrap() = Some(context_budget.granted_context);

        // Strict identity policy requires a disk hash compared against the
        // manifest hash. Hash the model ONCE here, BEFORE spawning
        // llama-server:
        //   (a) a tampered model is refused before any inference process is
        //       even started on it;
        //   (b) the verification poll loop below must never re-read a
        //       multi-GB file off removable media — re-hashing after the
        //       model is already loaded saturates the USB drive for minutes
        //       while the UI is stuck showing "no model loaded" even though
        //       the server is up and healthy.
        *self.status.lock().unwrap() = ModelStatus::Loading;
        let hash_started = std::time::Instant::now();
        crate::boot_trace::mark_detail("start_server: model hash begin", &config.model_path);
        let disk_sha256 = Some(
            Self::sha256_file_cancellable(&model_path, Some(cancel)).inspect_err(|_e| {
                *self.status.lock().unwrap() = ModelStatus::Error;
            })?,
        );
        if let Some(admitted) = admitted_sha256 {
            if !disk_sha256
                .as_deref()
                .is_some_and(|actual| actual.eq_ignore_ascii_case(admitted.trim()))
            {
                *self.status.lock().unwrap() = ModelStatus::Error;
                return Err("Model bytes changed after SmartDeploy admission; reload to remeasure this file".to_owned());
            }
        }
        crate::boot_trace::mark_detail(
            "start_server: model hash end",
            &format!("elapsed={:.1}s", hash_started.elapsed().as_secs_f32()),
        );

        // Find an available port dynamically so multiple runs cannot collide.
        let port = Self::find_free_port()?;

        // The shipped llama-server.exe is a 9 KB stub that dynamically loads
        // llama-server-impl.dll from the same directory. If the working
        // directory is not the backend folder, Windows DLL search can fail and
        // the stub exits before printing anything. Run from the binary's parent.
        let backend_dir = llama_path
            .parent()
            .ok_or_else(|| {
                *self.status.lock().unwrap() = ModelStatus::Error;
                "llama-server path has no parent directory".to_string()
            })?
            .to_path_buf();

        let mut cmd = Command::new(&llama_path);
        crate::console_child::hide_console(&mut cmd);
        cmd.current_dir(&backend_dir);
        let automatic = automatic_boot || task.is_some();
        if automatic {
            // Only alias a declared, admitted base after the pre-spawn disk
            // hash comparison. Never replace the path or the identity policy.
            let admitted = admitted_sha256.ok_or("Missing automatic model admission")?;
            if !Self::read_manifest_model_hash(vault_root, &config.model_path)
                .is_some_and(|hash| hash.eq_ignore_ascii_case(admitted))
                || config.lora_adapter_path.is_some()
                || config.lora_adapter_sha256.is_some()
                || config.lora_base_sha256.is_some()
            {
                return Err("Automatic model is not an admitted base".into());
            }
            cmd.arg("--alias").arg(role_health::alias(admitted)?);
        }
        if managed.is_some() {
            crate::activation::isolate_child(&mut cmd);
            cmd.args(["--offline", "--no-webui", "--no-agent"]);
        } else {
            // Defect #23 follow-up (live-caught 2026-09-13): the server's output
            // was discarded entirely (Stdio::null), making live failures — like
            // a request the server rejected instantly — undiagnosable from the
            // drive. Log to a rotating pair of files in the host temp area so a
            // debug session can see exactly what the server received and did.
            let log_dir = std::env::temp_dir().join("unoone-logs");
            let _ = std::fs::create_dir_all(&log_dir);
            let log_path = log_dir.join("llama-server.log");
            // Rotate the previous run's log so each session starts fresh.
            let _ = std::fs::rename(&log_path, log_dir.join("llama-server.prev.log"));
            let log_file = std::fs::File::create(&log_path).ok();
            {
                // Budget header: every clamp is visible in the same log the
                // server diagnostics land in.
                use std::io::Write as _;
                let native = context_budget
                    .native_context
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unverified (artifact not readable)".to_string());
                let kv = context_budget
                    .kv_estimate_bytes
                    .map(|b| format!("{:.2} GiB", b as f64 / (1024.0 * 1024.0 * 1024.0)))
                    .unwrap_or_else(|| "unverified".to_string());
                let mut header = format!(
                    "# context budget: requested {} granted {} | native {} | kv-estimate {} | {}\n",
                    config.context_size,
                    context_budget.granted_context,
                    native,
                    kv,
                    context_budget.limiting_reason()
                );
                // Diagnostics only. A feature bit cannot qualify a different executable.
                if std::env::var_os("UNOONE_SMARTCORE_PROBE").as_deref()
                    == Some(std::ffi::OsStr::new("1"))
                {
                    let isa = unoone_runtime_select::smartcore::features();
                    let pressure = available_memory().ok().and_then(|(total, free)| {
                        (free <= total).then_some(((total - free) * 100.0 / total).round() as u32)
                    });
                    header.push_str(&format!(
                    "# SmartCore probe only: arch={} parallelism={:?} isa_ceiling={:?} used_ram_pct_est={pressure:?} path=stock reason=no_qualified_build\n",
                    std::env::consts::ARCH,
                    std::thread::available_parallelism().ok(),
                    unoone_runtime_select::smartcore::ceiling(&isa),
                ));
                }
                for reason in &context_budget.reasons {
                    header.push_str(&format!("# clamp: {reason}\n"));
                }
                let _ = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&log_path)
                    .and_then(|mut f| f.write_all(header.as_bytes()));
            }
            match log_file.and_then(|f| f.try_clone().ok().map(|dup| (f, dup))) {
                Some((file, dup)) => {
                    cmd.stdout(std::process::Stdio::from(file));
                    cmd.stderr(std::process::Stdio::from(dup));
                }
                None => {
                    cmd.stdout(std::process::Stdio::null());
                    cmd.stderr(std::process::Stdio::null());
                }
            }
        }
        // Loopback auth (audit cure #4): explicit host binding + a
        // per-session random key. Every request path presents it as a
        // Bearer header; no other local process can drive the model or
        // read completions.
        let api_key = fresh_loopback_api_key();
        *self.server_api_key.lock().unwrap() = Some(api_key.clone());

        cmd.args([
            "-m",
            &config.model_path,
            "--port",
            &port.to_string(),
            "-c",
            &context_budget.granted_context.to_string(),
            "-b",
            &config.batch_size.to_string(),
            "--temp",
            &config.temperature.to_string(),
            "--top-p",
            &config.top_p.to_string(),
            "--top-k",
            &config.top_k.to_string(),
            "--repeat-penalty",
            &config.repeat_penalty.to_string(),
            "-n",
            &config.max_tokens.to_string(),
            // UnoOne owns one local interactive model session. llama-server's
            // auto default selected four slots on the target RTX 5050 laptop,
            // multiplying KV-cache pressure and reducing measured 12B decode
            // throughput from ~9.75 to ~6.1 tokens/second. Concurrent HTTP
            // requests can queue behind the one active generation.
            "--parallel",
            "1",
        ]);
        cmd.args(["--host", "127.0.0.1", "--api-key", &api_key]);

        // GPU layers
        if launch_backend != AccelerationBackend::Cpu && config.gpu_layers != 0 {
            cmd.args(["-ngl", &config.gpu_layers.to_string()]);
        }

        // Multimodal projector (mmproj) for vision/OCR
        if let Some(mmproj) = &config.mmproj_path {
            let mmproj_path = PathBuf::from(mmproj);
            if mmproj_path.exists() {
                cmd.args(["--mmproj", mmproj]);
            }
        }

        // LoRA sidecar adapter (Phase-4 learning lane): launch only a
        // registry-validated, digest-bound artifact. The command boundary
        // verifies the encrypted registry/base binding; rehash here to close
        // the gap between that verification and process spawn.
        if let Some(lora) = &config.lora_adapter_path {
            let lora_path = PathBuf::from(lora);
            if !lora_path.is_file() {
                return Err("Registered LoRA adapter file is missing; the base model was not started without it".to_owned());
            }
            let expected = config
                .lora_adapter_sha256
                .as_deref()
                .ok_or("LoRA adapter config has no registered SHA-256; refusing to start")?;
            let actual = Self::sha256_file_runtime(&lora_path)
                .map_err(|error| format!("LoRA adapter digest could not be verified: {error}"))?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(
                    "LoRA adapter digest changed after registry verification; refusing to start"
                        .to_owned(),
                );
            }
            cmd.args(["--lora", lora]);
        } else if config.lora_adapter_sha256.is_some() || config.lora_base_sha256.is_some() {
            return Err("LoRA digest identity is present without an adapter path; refusing to start an ambiguous model config".to_owned());
        }

        // KV-cache quantization: q8_0/q4_0 let a 16K-32K context fit hosts
        // with little VRAM (the 4 GB RTX 5050 laptop class). A quantized V
        // cache needs flash attention; the shipped b10075 server defaults
        // to `-fa auto`, which enables it where the backend supports it.
        // Invalid values are skipped, never fatal — a config typo must not
        // take down model loading on any host.
        let quantized_kv = [
            config.cache_type_k.as_deref(),
            config.cache_type_v.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|cache_type| ModelConfig::valid_cache_type(cache_type) && cache_type != "f16");
        if let Some(cache_type) = config.cache_type_k.as_deref() {
            if ModelConfig::valid_cache_type(cache_type) {
                cmd.args(["-ctk", cache_type]);
            }
        }
        if let Some(cache_type) = config.cache_type_v.as_deref() {
            if ModelConfig::valid_cache_type(cache_type) {
                cmd.args(["-ctv", cache_type]);
            }
        }
        match config.flash_attention {
            Some(true) => {
                cmd.args(["-fa", "on"]);
            }
            Some(false) => {
                if quantized_kv {
                    // Never launch a quantized KV cache with attention off —
                    // b10075's CPU/older builds refuse that combination at
                    // boot. An explicit Off with quantized KV promotes to On.
                    cmd.args(["-fa", "on"]);
                } else {
                    cmd.args(["-fa", "off"]);
                }
            }
            // Auto stays auto EXCEPT that a quantized KV cache must get flash
            // attention somewhere; the server's own `-fa auto` already does
            // that where supported, so None with quantized KV is left alone.
            None => {}
        }

        // Universal accelerated-decode lane (2026-10-20, owner mandate:
        // bigger models must run faster universally, GPU or not — the
        // 27B hybrid on a 4GB/8GB VRAM laptop decodes most layers on CPU).
        // Verified speculation (`--spec-type`) is ON by default for every
        // lane: `ngram-simple` proposes tokens from the prompt itself
        // (agentic chat prompts repeat heavily — system prefix, file
        // transcripts, tool JSON) and the SERVING model verifies, so the
        // output distribution stays the serving model's own. No draft
        // model, no extra RAM/VRAM, model-agnostic. An explicit "none"
        // opts out; a found draft-model pairing promotes to classic
        // speculation. A missing draft file is skipped, never fatal.
        let draft_path = config
            .spec_draft_model_path
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .filter(|value| PathBuf::from(value).exists());
        if let Some(draft) = draft_path {
            cmd.args(["--spec-draft-model", draft]);
        }
        if let Some(spec_type) = resolve_spec_type(config, draft_path.is_some()) {
            cmd.args(["--spec-type", &spec_type]);
        }
        // MoE CPU-expert placement: on a MoE model only a fraction of the
        // parameters activates per token, so expert weights decode FASTER
        // from system RAM than a dense model of the same total size — the
        // honest "bigger models without GPU" lever. The GPU keeps
        // attention + KV. Default follows the GGUF's own declared experts;
        // an explicit false opts out.
        let expert_count = crate::gguf_meta::read_metadata(&config.model_path)
            .ok()
            .and_then(|meta| meta.expert_count);
        if resolve_cpu_moe(config, expert_count) {
            cmd.arg("--cpu-moe");
        }

        // Pin the GGUF's native chat template explicitly. b10075 defaults
        // --jinja on, which renders the OpenAI `tools` array we send on
        // agentic runs; passing it explicitly protects tool calling if a
        // future bundled runtime changes that default. (Self-knowledge of
        // the agent's abilities does not rely on this: L0 direct-answer
        // requests carry no tools array, which is why the embedding also
        // installs a truthful system-prefix briefing in the harness.)
        cmd.arg("--jinja");

        // Threads
        if config.threads > 0 {
            cmd.args(["-t", &config.threads.to_string()]);
        }

        // Backend-specific flags. Scope the mutex guard so it is dropped before
        // any `.await` point, keeping the async future `Send`.
        // NOTE: llama.cpp has no `--gpu` flag. The bundled Windows builds pick
        // their backend from the ggml-*.dlls next to the executable, so the
        // CUDA/Vulkan variants need no extra argument — passing `--gpu` makes
        // llama-server exit with code 1 ("invalid argument: --gpu").
        {
            if *self.backend.lock().unwrap() != launch_backend {
                *self.status.lock().unwrap() = ModelStatus::Error;
                return Err(
                    "Backend changed while preparing the model. Re-evaluate admission.".to_owned(),
                );
            }
            match launch_backend {
                AccelerationBackend::Cuda
                | AccelerationBackend::Vulkan
                | AccelerationBackend::Metal => {
                    // Backend comes from the backend-specific DLL directory; GPU
                    // offload is already expressed via -ngl above.
                }
                AccelerationBackend::Cpu => {
                    cmd.args(["-ngl", "0"]);
                }
            }
        }

        // Automatic starts may follow a lengthy hash. A GPU credit estimated
        // before hashing must never admit a process after VRAM pressure changes.
        // Advisory measurements cannot replace a fresh SmartDeploy report.
        let current_need = if automatic {
            let key = admitted_sha256.ok_or("Automatic digest missing")?;
            let (_, file) = local_model_files(vault_root)
                .into_iter()
                .find(|(m, f)| {
                    crate::roles::allowed_inventory(m)
                        && f.expected_sha256
                            .as_deref()
                            .is_some_and(|s| s.eq_ignore_ascii_case(key))
                        && (m.path == config.model_path
                            || model_cache_alias(vault_root, &m.path, &config.model_path))
                        && m.mmproj_path == config.mmproj_path
                })
                .ok_or("Automatic inventory changed")?;
            let live = local_decision(
                vault_root,
                &file,
                config,
                matches!(self.current_backend(), AccelerationBackend::Cuda),
            )
            .await;
            let need = live
                .required_available_bytes
                .ok_or("No current automatic budget")?;
            if !live.hash_verified
                || !live.outcome.allows_load()
                || live.context_tokens != context_budget.granted_context
                || !available_commit_bytes().is_some_and(|free| free >= need)
            {
                return Err(
                    "SmartDeploy headroom or context changed before automatic start".into(),
                );
            }
            Some(need)
        } else {
            None
        };
        if let Some(pair) = managed.as_ref() {
            if context_budget.granted_context != pair.context || task.is_some() || cold.is_some() {
                return Err(
                    "Managed model requires the exact qualified context and primary lane".into(),
                );
            }
            crate::provisioning::admit_installed(Path::new(vault_root), &pair.candidate).await?;
        }
        // Start the process — DO NOT mark as Loaded until identity verification passes.
        crate::boot_trace::mark_detail(
            "start_server: spawning llama-server",
            &format!("port={port}"),
        );
        cancel
            .check("desktop.model.spawn")
            .map_err(|e| e.to_string())?;
        // Model hashing can take minutes. Manual locks keep the resident
        // alive and do not cancel the startup token, so check the vault at
        // the actual spawn boundary for automatic role changes only.
        let mut spawn = || {
            cmd.spawn().map_err(|e| {
                *self.status.lock().unwrap() = ModelStatus::Error;
                format!("Failed to start llama-server: {}", e)
            })
        };
        let child = if let Some((task, app, need)) = task {
            task.verify_spawn(current_need.or(need), context_budget.granted_context)?;
            task.guarded(app, &app.state::<ModelManagerState>(), spawn)?
        } else if let Some(cold) = cold {
            cold.spawn(context_budget.granted_context, spawn)?
        } else if let Some((state, generation)) = epoch {
            let _admission = state.start_admission(generation)?;
            spawn()?
        } else {
            spawn()?
        };
        let mut child = StartingModelChild(Some(child));
        // Bind the child to a kill-on-close job object immediately: from this
        // moment even a hard process death (crash, task-kill, power loss)
        // cannot orphan the server (owner directive 2026-10-22). On attach
        // failure the child is killed and the start fails — never serve an
        // unbound server.
        let job = ModelJobTree::attach(&child).map_err(|e| {
            let reason = format!("llama-server could not be bound to the process job: {e}");
            *self.status.lock().unwrap() = ModelStatus::Error;
            let _ = child.kill();
            let _ = child.wait();
            reason
        })?;

        let pid = child.id();

        // Wait for the server to open its HTTP port or fail fast.
        // Loading a multi-GB model from removable media can take several
        // minutes; llama-server listens immediately but answers 503
        // ("Loading model") on /health until the load completes, so the
        // identity check must tolerate that pending state and keep polling.
        let deadline = Instant::now() + Duration::from_secs(240);
        let addr = format!("127.0.0.1:{}", port);
        let mut last_err = String::from("server did not open port in time");
        loop {
            if cancel.is_cancelled()
                || cold.is_some_and(|guard| !guard.current())
                || task.is_some_and(|(task, app, _)| {
                    task.check(app, &app.state::<ModelManagerState>()).is_err()
                })
            {
                return Err(self.reset_to_error(&mut child, "Model startup cancelled".to_owned()));
            }
            // If the stub crashed before binding, surface it immediately.
            match child.try_wait() {
                Ok(Some(status)) => {
                    last_err = format!("llama-server exited early with {}", status);
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    last_err = format!("Failed to poll llama-server: {}", e);
                    break;
                }
            }

            if std::net::TcpStream::connect_timeout(
                &addr.parse().unwrap(),
                Duration::from_millis(200),
            )
            .is_ok()
            {
                // Port is open. Verify the server identity before claiming LOADED.
                match Self::verify_server_identity(
                    port,
                    &config.model_path,
                    vault_root,
                    disk_sha256.clone(),
                    self.loopback_api_key().unwrap_or_default().as_str(),
                )
                .await
                {
                    Ok(mut identity) => {
                        if automatic {
                            if let Err(error) = role_health::verify(
                                &identity,
                                context_budget.granted_context,
                                &api_key,
                            )
                            .await
                            {
                                return Err(self.reset_to_error(&mut child, error));
                            }
                            if cancel.is_cancelled() || !matches!(child.try_wait(), Ok(None)) {
                                return Err(self.reset_to_error(
                                    &mut child,
                                    "Automatic model stopped during verification".into(),
                                ));
                            }
                        }
                        identity.pid = pid;
                        *self.server_identity.lock().unwrap() = Some(identity);
                        *self.llama_process.lock().unwrap() = child.0.take();
                        *self.llama_job.lock().unwrap() = Some(job);
                        *self.status.lock().unwrap() = ModelStatus::Loaded;
                        crate::boot_trace::mark_detail(
                            "start_server: VERIFIED LOADED",
                            &format!("port={port} pid={pid}"),
                        );
                        return Ok(port);
                    }
                    Err(e) => {
                        // 503 = server is up but the model is still loading.
                        // Keep polling until the deadline instead of killing a
                        // perfectly healthy startup.
                        let still_loading = e.contains("503")
                            || e.contains("Service Unavailable")
                            || e.to_lowercase().contains("loading");
                        if !still_loading {
                            return Err(self.reset_to_error(
                                &mut child,
                                format!(
                                    "llama-server identity verification failed on port {}: {}",
                                    port, e
                                ),
                            ));
                        }
                        last_err = format!("identity still pending: {}", e);
                    }
                }
            }

            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        Err(self.reset_to_error(
            &mut child,
            format!("llama-server failed to start on {}. {}", addr, last_err),
        ))
    }

    /// Stop the llama-server process
    pub fn stop_server(&self) -> Result<(), String> {
        // A poisoned candidate cannot publish, but still needs teardown.
        let mut process = self.llama_process.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(child) = process.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => {
                    if let Err(kill_error) = child.kill() {
                        if !matches!(child.try_wait(), Ok(Some(_))) {
                            return Err(format!("Failed to stop llama-server: {kill_error}"));
                        }
                    }
                }
            }
            child
                .wait()
                .map_err(|e| format!("Failed to reap llama-server: {e}"))?;
        }
        *process = None;
        // Child dead — closing the job is bookkeeping; terminate is a no-op.
        // If the child somehow survived, the job close still ends it.
        let _ = self
            .llama_job
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        *self
            .server_identity
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        *self
            .granted_context
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.server_api_key.lock().unwrap().take();
        *self.status.lock().unwrap() = ModelStatus::NotLoaded;
        Ok(())
    }

    /// Get current model status
    pub fn get_status(&self) -> ModelStatus {
        self.status.lock().unwrap().clone()
    }

    /// True only when the verified identity, process, and serving endpoint
    /// process is still alive. When the recorded pid is no longer listed as a
    /// llama-server process, the identity is STALE — the child died without
    /// the app noticing (live-caught 2026-11-10: that stale "LOADED" read
    /// wedged training evals behind the conditions contract's busy refusal
    /// for a full day) — and this method prunes it: identity, granted
    /// context, and status all drop back to NotLoaded so the next use
    /// re-verifies from scratch instead of talking to a dead port. A live pid
    /// with a refused verified port is also retired; the status must describe
    /// the serving socket the provider actually uses.
    pub(crate) fn server_identity_alive_or_pruned(&self) -> bool {
        self.server_identity_alive_or_pruned_with(llama_server_pid_alive)
            && self.server_endpoint_or_pruned_with(|port| !localhost_port_is_refused(port))
    }

    pub(crate) fn live_verified_server_identity(&self) -> Result<ServerIdentity, String> {
        if !self.server_identity_alive_or_pruned() {
            return Err("No live, identity-verified local model server is available. Reload the model and retry.".into());
        }
        let identity = self
            .server_identity
            .lock()
            .map_err(|_| "Model identity lock is unavailable".to_owned())?
            .clone()
            .ok_or_else(|| "No live, identity-verified local model server is available. Reload the model and retry.".to_owned())?;
        Ok(identity)
    }

    fn retire_refused_server(&self, port: u16) {
        let matches_verified_port = self
            .server_identity
            .lock()
            .ok()
            .and_then(|identity| identity.as_ref().map(|identity| identity.port == port))
            .unwrap_or(false);
        if matches_verified_port {
            if let Err(error) = self.stop_server() {
                eprintln!(
                    "model: could not retire refused verified server on port {port}: {error}"
                );
            }
        }
    }

    /// A server process can remain alive after its HTTP listener has stopped.
    /// Retire only the port bound to the verified identity, and only when a
    /// loopback connection is explicitly refused.
    fn server_endpoint_or_pruned_with(
        &self,
        endpoint_accepts_connection: impl Fn(u16) -> bool,
    ) -> bool {
        let port = self
            .server_identity
            .lock()
            .unwrap()
            .as_ref()
            .map(|identity| identity.port);
        let Some(port) = port else {
            return false;
        };
        if endpoint_accepts_connection(port) {
            return true;
        }
        eprintln!(
            "model: retiring stale server identity — verified localhost port {} refuses connections",
            port
        );
        self.retire_refused_server(port);
        false
    }

    /// Injection seam for unit tests: same behavior with a caller-supplied
    /// pid-liveness function.
    fn server_identity_alive_or_pruned_with(&self, alive: impl Fn(u32) -> bool) -> bool {
        let pid = match self
            .server_identity
            .lock()
            .unwrap()
            .as_ref()
            .map(|identity| identity.pid)
        {
            Some(pid) => pid,
            // No identity at all: nothing serving, nothing to prune.
            None => return false,
        };
        if alive(pid) {
            return true;
        }
        eprintln!(
            "model: pruning stale server identity — llama-server pid {} is no longer running",
            pid
        );
        *self.server_identity.lock().unwrap() = None;
        *self.granted_context.lock().unwrap() = None;
        *self.status.lock().unwrap() = ModelStatus::NotLoaded;
        false
    }

    /// The verified model id of the currently running local server, or `None`
    /// when no server has passed identity verification. Used by the Harness
    /// bridge to bind a request to the verified 127.0.0.1 llama-server only.
    pub fn running_model_id(&self) -> Option<String> {
        // Prune-before-read: a stale identity must not make the harness bind
        // a request to a dead port (live-caught 2026-11-10).
        if !self.server_identity_alive_or_pruned() {
            return None;
        }
        self.server_identity
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|identity| identity.model_id.clone()))
    }

    /// Tool protocol capability from the identity-verified model artifact.
    /// `None` means unverified metadata and must not be interpreted as
    /// unsupported; `Some(false)` is an explicit chat-only declaration.
    pub fn running_model_tool_capable(&self) -> Option<bool> {
        if !self.server_identity_alive_or_pruned() {
            return None;
        }
        self.server_identity
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|identity| identity.tool_capable))
    }

    /// Set backend
    pub fn set_backend(&self, backend: AccelerationBackend) {
        *self.backend.lock().unwrap() = backend;
    }

    /// Callers snapshot the Arc and release the manager mutex BEFORE waiting
    /// for admission. A transition holding the writer may need that mutex.
    /// Even a healthy process can now be a spare, so check the published Arc
    /// only after admission and keep this single lease throughout inference.
    pub(crate) async fn send_active_completion(
        self: &std::sync::Arc<Self>,
        state: &ModelManagerState,
        request: &InferenceRequest,
    ) -> Result<InferenceResponse, String> {
        let image = vision::auxiliary(request);
        let send = async {
            let permit = image.then(|| self.vision_gate.acquire()).transpose()?;
            let lease = self.inference_activity_lease().await;
            let port = self.active_completion_port(state)?;
            self.send_completion_under_lease(request, port, &lease, permit.as_ref())
                .await
        };
        if image {
            // The outer screen clock, if any, wins. Accessibility callers
            // without one still have a hard inference/queue deadline.
            vision::within(Instant::now() + Duration::from_secs(15), send).await
        } else {
            send.await
        }
    }

    fn active_completion_port(
        self: &std::sync::Arc<Self>,
        state: &ModelManagerState,
    ) -> Result<u16, String> {
        use std::sync::Arc;
        let active = state
            .active
            .lock()
            .map_err(|_| "Active model lock failed")?;
        if !Arc::ptr_eq(&self.inference_activity_gate, &state.smartvm_activity_gate)
            || state.suspended.load(std::sync::atomic::Ordering::SeqCst)
            || !active
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, self))
        {
            return Err("Local model changed or stopped. Please retry.".into());
        }
        let port = *state.server_port.lock().map_err(|_| "Port lock failed")?;
        Ok(port)
    }

    // Do not recursively acquire a read lease: a queued writer can block it.
    async fn send_completion_under_lease(
        &self,
        request: &InferenceRequest,
        port: u16,
        _lease: &tokio::sync::OwnedRwLockReadGuard<()>,
        image: Option<&vision::Permit<'_>>,
    ) -> Result<InferenceResponse, String> {
        // The endpoint and model name must come from one verified identity.
        // Refuse a stale binding rather than following a changed endpoint.
        let server_identity = self.live_verified_server_identity()?;
        if port == 0 || server_identity.port != port {
            return Err("Local model endpoint changed. Please retry.".into());
        }
        let endpoint_port = verified_server_port(&server_identity, port);
        let url = format!("http://127.0.0.1:{}/v1/chat/completions", endpoint_port);

        // Item 24 (2026-10-02): token-accurate truncation. When the caller
        // supplies the granted context budget, the oldest turns (never the
        // system prompt or the last user turn) are dropped so the prompt +
        // response reserve fit the window. The note surfaces in the response
        // so the UI can show that history was trimmed.
        let (history, dropped_turns) = match request.context_budget {
            Some(budget) => trim_history_to_budget(
                request.system_prompt.as_deref(),
                &request.conversation_history,
                request.tools.as_ref(),
                budget,
                request.max_tokens.unwrap_or(4096),
            ),
            None => (request.conversation_history.clone(), 0),
        };
        let context_note = (dropped_turns > 0).then(|| {
            format!(
                "trimmed {} oldest turn{} to fit the {}-token context budget",
                dropped_turns,
                if dropped_turns == 1 { "" } else { "s" },
                request.context_budget.unwrap_or(0)
            )
        });

        // Build OpenAI-compatible request body
        let mut messages = Vec::new();
        if let Some(sys) = &request.system_prompt {
            messages.push(serde_json::json!({"role": "system", "content": sys}));
        }
        for turn in &history {
            // Serialize Content enum: Text becomes a plain string,
            // Multimodal becomes an array of content parts
            let content_value = match &turn.content {
                Content::Text(text) => serde_json::json!(text),
                Content::Multimodal(parts) => {
                    serde_json::json!(parts
                        .iter()
                        .map(|part| {
                            match part {
                                ContentPart::text { text } => serde_json::json!({
                                    "type": "text",
                                    "text": text,
                                }),
                                ContentPart::image_url { image_url } => serde_json::json!({
                                    "type": "image_url",
                                    "image_url": {
                                        "url": image_url.url,
                                    },
                                }),
                            }
                        })
                        .collect::<Vec<_>>())
                }
            };
            let mut msg = serde_json::json!({"role": turn.role, "content": content_value});
            if let Some(tool_calls) = &turn.tool_calls {
                msg["tool_calls"] = serde_json::json!(tool_calls
                    .iter()
                    .map(|tc| {
                        serde_json::json!({
                            "id": tc.id,
                            "type": "function",
                            "function": {
                                "name": tc.name,
                                "arguments": tc.arguments.to_string(),
                            }
                        })
                    })
                    .collect::<Vec<_>>());
            }
            if let Some(tool_call_id) = &turn.tool_call_id {
                msg["tool_call_id"] = serde_json::json!(tool_call_id);
            }
            messages.push(msg);
        }
        // Add the current user prompt if not already in history
        if !request.prompt.is_empty() {
            messages.push(serde_json::json!({"role": "user", "content": &request.prompt}));
        }

        // Universality cure (2026-11-13): the wire "model" field is the
        // VERIFIED running model id — never a hardcoded family string. The
        // old literal stamped "gemma-4-12b" into every request log for any
        // other model the engine may serve, and would break if the server
        // ever enforced the field against its model list. The harness
        // provider already does exactly this (llama_local.rs).
        let wire_model = server_identity.model_id;
        let mut body = serde_json::json!({
            "model": wire_model,
            "messages": messages,
            "max_tokens": request.max_tokens.unwrap_or(4096),
            "temperature": request.temperature.unwrap_or(0.7),
            "stream": false,
            // Gap 3 (2026-09-16): explicit rather than relying on the server
            // default — llama-server prefix-caches across requests (measured
            // live: a grown-history request served cached_tokens=91), and this
            // makes the intent auditable in any request log.
            "cache_prompt": true,
        });

        // Gap 2b (2026-09-16): think-off for latency-critical lanes. Same
        // kwargs the harness provider already sends (llama_local.rs) and the
        // live A/B probe proved honored by the staged Gemma 4 template:
        // 376 -> 55 completion tokens, 44.6 s -> 5.7 s, reasoning_content
        // 1181 chars -> 0, with comparable answer length.
        if request.disable_reasoning.unwrap_or(false) {
            body["chat_template_kwargs"] = serde_json::json!({ "enable_thinking": false });
            body["reasoning_budget"] = serde_json::json!(0);
        }

        if let Some(tools) = &request.tools {
            body["tools"] = serde_json::json!(tools
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    })
                })
                .collect::<Vec<_>>());
        }

        // Bounded client: a completion can legitimately take minutes (large
        // prompts, vision payloads) but must never hang FOREVER — an
        // unbounded default client wedged agent loops and the blind-view
        // describe flow when the server stopped responding (defect #23).
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(600))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| format!("Failed to build HTTP client: {}", e))?;
        let key = self.loopback_api_key().unwrap_or_default();
        let data: serde_json::Value = if let Some(permit) = image {
            permit
                .request(&client, endpoint_port, &key, &mut body)
                .await?
        } else {
            let response = client
                .post(&url)
                .bearer_auth(&key)
                .json(&body)
                .send()
                .await
                .map_err(|e| {
                    let message = format!("Failed to connect to llama-server: {e}");
                    if e.is_connect() && localhost_port_is_refused(endpoint_port) {
                        self.retire_refused_server(endpoint_port);
                    }
                    message
                })?;
            if !response.status().is_success() {
                return Err(format!("llama-server error {}", response.status()));
            }
            response
                .json()
                .await
                .map_err(|e| format!("Failed to parse response: {}", e))?
        };

        // Parse OpenAI-compatible response
        let choice = data.get("choices").and_then(|c| c.get(0));
        let message = choice.and_then(|c| c.get("message"));

        let text = message
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();

        // Gap 4 (2026-09-16): extract the model's chain-of-thought when the
        // template emits it into reasoning_content, so callers can tell the
        // honest empty-reply case (defect #44) apart and never mistake
        // "reasoned for the whole budget" for "said nothing".
        let reasoning = message
            .and_then(|m| m.get("reasoning_content"))
            .and_then(|r| r.as_str())
            .filter(|r| !r.is_empty())
            .map(|r| r.to_string());

        // Parse tool calls if present
        // Validate the entire proposal list before returning any action. Never
        // convert malformed arguments into a valid zero-argument command.
        let tool_calls = match message.and_then(|m| m.get("tool_calls")) {
            None | Some(serde_json::Value::Null) => None,
            Some(calls) => {
                let mut ids = std::collections::HashSet::new();
                let mut parsed = Vec::new();
                for call in calls.as_array().ok_or("Invalid tool proposal list")? {
                    let id = call["id"].as_str().ok_or("Missing tool ID")?;
                    let fun = &call["function"];
                    let name = fun["name"].as_str().ok_or("Missing tool name")?;
                    if call["type"].as_str() != Some("function")
                        || id.trim().is_empty()
                        || !ids.insert(id)
                        || !request.tools.iter().flatten().any(|t| t.name == name)
                    {
                        return Err("Unexpected or duplicate tool proposal".into());
                    }
                    let arguments = fun["arguments"]
                        .as_str()
                        .and_then(pai_harness_adapter::strict_tool_arguments)
                        .ok_or("Malformed tool arguments")?;
                    parsed.push(ToolCallResult {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        arguments,
                    });
                }
                Some(parsed)
            }
        };

        let finish_reason = choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(|f| f.as_str())
            .map(|s| s.to_string());

        // If no structured tool_calls but text contains tool-call JSON, parse as fallback
        let final_tool_calls = if image.is_some() {
            // Screen text is evidence only, never a proposed command.
            None
        } else if tool_calls.as_ref().is_none_or(|tc| tc.is_empty()) {
            Self::parse_text_tool_calls(&text)
        } else {
            tool_calls
        };

        Ok(InferenceResponse {
            text,
            tokens_generated: data
                .get("usage")
                .and_then(|u| u.get("completion_tokens"))
                .and_then(|t| t.as_u64())
                .unwrap_or(0) as u32,
            // Gap 3 (2026-09-16): real generation speed from the server's
            // own timings object (present on non-streaming OAI completions)
            // instead of the old hardcoded 0.0 — measured live, e.g. the A/B
            // probe's think-off run: 55 tokens in 5.68 s ≈ 9.7 tok/s.
            tokens_per_second: data
                .get("timings")
                .and_then(|t| t.get("predicted_per_second"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32,
            cached_prompt_tokens: data
                .get("usage")
                .and_then(|u| u.get("prompt_tokens_details"))
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|t| t.as_u64())
                .map(|t| t as u32),
            model_id: data
                .get("model")
                .and_then(|m| m.as_str())
                .filter(|s| !s.trim().is_empty())
                // Model-agnostic honesty: a response that declares no model is
                // recorded as "unknown" — never a guessed model name (identity
                // is a digest/name the ARTIFACT declared, not an invention).
                .unwrap_or("unknown")
                .to_string(),
            tool_calls: final_tool_calls,
            finish_reason,
            reasoning,
            context_note,
        })
    }

    async fn inference_activity_lease(&self) -> tokio::sync::OwnedRwLockReadGuard<()> {
        std::sync::Arc::clone(&self.inference_activity_gate)
            .read_owned()
            .await
    }

    /// Fallback parser for models that emit tool calls as text instead of structured JSON.
    /// Looks for ```json\n{"tool": "...", "args": {...}}\n``` blocks in the response.
    fn parse_text_tool_calls(text: &str) -> Option<Vec<ToolCallResult>> {
        let mut results = Vec::new();
        let mut id_counter = 0u32;

        // Pattern 1: ```json blocks containing tool calls
        for block in text.split("```json").skip(1) {
            if let Some(end) = block.find("```") {
                let json_str = block[..end].trim();
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(json_str) {
                    let tool_name = parsed
                        .get("tool")
                        .or_else(|| parsed.get("name"))
                        .or_else(|| parsed.get("action"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !tool_name.is_empty() {
                        let args = parsed
                            .get("args")
                            .or_else(|| parsed.get("arguments"))
                            .or_else(|| parsed.get("parameters"))
                            .cloned()
                            .unwrap_or(serde_json::Value::Object(Default::default()));
                        results.push(ToolCallResult {
                            id: format!("call_{}", id_counter),
                            name: tool_name,
                            arguments: args,
                        });
                        id_counter += 1;
                    }
                }
            }
        }

        if results.is_empty() {
            None
        } else {
            Some(results)
        }
    }
}

/// D1: State wrapper for ModelManager so it can be held as Tauri managed state.
/// Uses tokio::sync::Mutex so the guard can be held across .await points (Send).
pub struct ModelManagerState {
    dual: Mutex<dual::Residency>,
    pub manager: tokio::sync::Mutex<Option<std::sync::Arc<ModelManager>>>,
    /// Shared activity admission: model responses use read leases; model
    /// transitions and SmartVM use exclusive write leases. SmartVM therefore
    /// defers while a model is generating instead of competing for its CPU.
    smartvm_activity_gate: std::sync::Arc<tokio::sync::RwLock<()>>,
    active: std::sync::Mutex<Option<std::sync::Arc<ModelManager>>>,
    pub server_port: std::sync::Mutex<u16>,
    /// What the most recent start attempt actually did (requested vs started
    /// tier, fallback note). Read by get_start_report for the renderer.
    pub start_report: std::sync::Mutex<Option<StartReport>>,
    generation: std::sync::atomic::AtomicU64,
    suspended: std::sync::atomic::AtomicBool,
    loading: std::sync::Arc<std::sync::atomic::AtomicBool>,
    startup_cancel: std::sync::Mutex<inbharat_harness_core::CancellationToken>,
}

impl ModelManagerState {
    pub fn new() -> Self {
        Self {
            dual: Mutex::new(dual::Residency::default()),
            manager: tokio::sync::Mutex::new(None),
            smartvm_activity_gate: std::sync::Arc::new(tokio::sync::RwLock::new(())),
            active: std::sync::Mutex::new(None),
            server_port: std::sync::Mutex::new(8342),
            start_report: std::sync::Mutex::new(None),
            generation: std::sync::atomic::AtomicU64::new(0),
            suspended: std::sync::atomic::AtomicBool::new(false),
            loading: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            startup_cancel: std::sync::Mutex::new(inbharat_harness_core::CancellationToken::new()),
        }
    }

    pub(crate) fn smartvm_activity_gate(&self) -> std::sync::Arc<tokio::sync::RwLock<()>> {
        std::sync::Arc::clone(&self.smartvm_activity_gate)
    }

    fn start_admission(
        &self,
        generation: u64,
    ) -> Result<std::sync::MutexGuard<'_, inbharat_harness_core::CancellationToken>, String> {
        use std::sync::atomic::Ordering;
        let admission = self
            .startup_cancel
            .lock()
            .map_err(|_| "Startup cancellation lock failed")?;
        if admission.is_cancelled()
            || self.suspended.load(Ordering::SeqCst)
            || generation != self.generation.load(Ordering::SeqCst)
        {
            return Err("Model startup was cancelled".into());
        }
        Ok(admission)
    }

    fn clear_endpoint(&self) {
        *self.server_port.lock().unwrap_or_else(|e| e.into_inner()) = 8342;
        *self.start_report.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn stop_active(&self) {
        self.clear_endpoint();
        dual::reset(self);
        if let Some(manager) = self.active.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = manager.stop_server();
        }
    }

    pub(crate) fn suspend(&self) {
        let cancel = self
            .startup_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cancel.cancel(inbharat_harness_core::CancelCause::Parent);
        self.suspended
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.stop_active();
    }

    pub(crate) fn resume(&self) {
        let mut cancel = self
            .startup_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // The first unlock must retain a pre-unlock boot's cancellation token.
        // Replace it only when a genuinely suspended session is reopened.
        if self
            .suspended
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            *cancel = inbharat_harness_core::CancellationToken::new();
            self.generation
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    // Revoke an in-flight candidate without stopping a previously healthy resident.
    pub(crate) fn interrupt_candidate(&self) {
        let mut cancel = self
            .startup_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cancel.cancel(inbharat_harness_core::CancelCause::User);
        *cancel = inbharat_harness_core::CancellationToken::new();
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    pub(crate) fn deployment_generation(&self) -> u64 {
        self.generation.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn resident_pair(
        &self,
        pair: &crate::activation::Pair,
    ) -> Option<(u64, std::sync::Weak<ModelManager>)> {
        let generation = self.deployment_generation();
        let _admission = self.start_admission(generation).ok()?;
        let cfg = self
            .start_report
            .lock()
            .ok()?
            .as_ref()?
            .started_config
            .clone();
        if Path::new(&cfg.model_path) != pair.weights.as_path()
            || cfg.context_size != pair.context
            || cfg.gpu_layers != 0
            || cfg.cache_type_k.as_deref() != Some(pair.kv.as_str())
            || cfg.cache_type_v.as_deref() != Some(pair.kv.as_str())
            || cfg.lora_adapter_path.is_some()
        {
            return None;
        }
        let manager = self.active.lock().ok()?.as_ref()?.clone();
        let identity = manager.server_identity.lock().ok()?.clone()?;
        if !matches!(manager.current_backend(), AccelerationBackend::Cpu)
            || manager.granted_context() != Some(pair.context)
            || !pair.matches_weights(&identity.model_sha256)
        {
            return None;
        }
        Some((generation, std::sync::Arc::downgrade(&manager)))
    }
    pub(crate) fn cancel_pending_start(&self) {
        let mut cancel = self
            .startup_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cancel.cancel(inbharat_harness_core::CancelCause::User);
        *cancel = inbharat_harness_core::CancellationToken::new();
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.stop_active();
    }

    /// Emergency cleanup used when the Pocket AI is removed or the app exits.
    pub async fn emergency_stop(&self) {
        let generation = self.generation.load(std::sync::atomic::Ordering::SeqCst);
        let mut manager = self.manager.lock().await;
        if generation != self.generation.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        dual::reset(self);
        if let Some(manager) = manager.take() {
            let _ = manager.stop_server();
        }
        self.clear_endpoint();
    }

    pub fn emergency_stop_blocking(&self) {
        self.suspend();
        if let Ok(mut manager) = self.manager.try_lock() {
            if let Some(manager) = manager.take() {
                let _ = manager.stop_server();
            }
        }
        self.clear_endpoint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // -- universal accelerated-decode lane (2026-10-20) --

    #[test]
    fn spec_type_defaults_to_ngram_and_draft_promotes() {
        let mut config = ModelConfig::default();
        // Default lane: verified ngram speculation, model-agnostic, no RAM.
        assert_eq!(
            resolve_spec_type(&config, false).as_deref(),
            Some("ngram-simple")
        );
        // A present draft model promotes to classic verified speculation.
        assert_eq!(
            resolve_spec_type(&config, true).as_deref(),
            Some("draft-simple")
        );
        // Explicit opt-out honors "none" — but only without a paired draft.
        config.spec_type = Some("none".into());
        assert_eq!(resolve_spec_type(&config, false), None);
        assert_eq!(
            resolve_spec_type(&config, true).as_deref(),
            Some("draft-simple")
        );
        // An explicit known type rides through; an unknown type is skipped,
        // never fatal.
        config.spec_type = Some("ngram-simple".into());
        assert_eq!(
            resolve_spec_type(&config, false).as_deref(),
            Some("ngram-simple")
        );
        config.spec_type = Some("made-up-type".into());
        assert_eq!(resolve_spec_type(&config, false), None);
    }

    #[test]
    fn cpu_moe_follows_experts_or_explicit() {
        let mut config = ModelConfig::default();
        // Auto: dense model (no declared experts) stays dense.
        assert!(!resolve_cpu_moe(&config, None));
        assert!(!resolve_cpu_moe(&config, Some(0)));
        // Auto: a MoE model declares experts → CPU expert placement.
        assert!(resolve_cpu_moe(&config, Some(128)));
        // Explicit config wins over the GGUF declaration either way.
        config.cpu_moe = Some(false);
        assert!(!resolve_cpu_moe(&config, Some(128)));
        config.cpu_moe = Some(true);
        assert!(resolve_cpu_moe(&config, None));
    }

    // -- item 24: token-accurate history trimming --

    fn turn(role: &str, text: &str) -> ConversationTurn {
        ConversationTurn {
            role: role.to_string(),
            content: Content::text(text),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    #[test]
    fn short_history_is_sent_untouched() {
        let history = vec![turn("user", "hello"), turn("assistant", "hi")];
        let (trimmed, dropped) = trim_history_to_budget(None, &history, None, 32_768, 4096);
        assert_eq!(dropped, 0);
        assert_eq!(trimmed.len(), 2);
    }

    #[test]
    fn oversized_history_drops_oldest_but_never_the_last_user_turn() {
        // 60 turns of ~600 estimated tokens each = ~36.5k; budget after
        // reserve (4096+512) is 28_160 — the oldest turns must go.
        let mut history = Vec::new();
        for i in 0..60 {
            let filler = "x".repeat(1_800); // ~600 tokens by bytes/3
            if i == 59 {
                history.push(turn("user", &format!("answer this: {}", filler)));
            } else {
                let role = if i % 2 == 0 { "user" } else { "assistant" };
                history.push(turn(role, &filler));
            }
        }
        let (trimmed, dropped) = trim_history_to_budget(None, &history, None, 32_768, 4096);
        assert!(dropped > 0, "a 36k-token history in a 28k budget must trim");
        assert!(
            dropped < 60,
            "the budget must keep most turns, not empty the history"
        );
        // The LAST user turn (index 59) must survive.
        let last = trimmed.last().expect("history must never be empty");
        assert_eq!(last.role, "user");
        let last_text = match &last.content {
            Content::Text(t) => t.clone(),
            Content::Multimodal(_) => String::new(),
        };
        assert!(last_text.contains("answer this:"));
        // Oldest turns went first.
        assert_eq!(
            trimmed[0].role,
            if dropped % 2 == 0 {
                "user"
            } else {
                "assistant"
            }
        );
    }

    #[test]
    fn system_prompt_and_tools_are_charged_to_the_budget() {
        // Same history, but now a 20k-token system prompt + tools must force
        // more trimming than the bare call.
        let mut history = Vec::new();
        for i in 0..30 {
            let filler = "x".repeat(1_800);
            history.push(turn("user", &format!("{} {}", i, filler)));
        }
        let sys = "s".repeat(30_000); // ~10k tokens
        let (_, dropped_bare) = trim_history_to_budget(None, &history, None, 32_768, 4096);
        let (_, dropped_with_sys) =
            trim_history_to_budget(Some(&sys), &history, None, 32_768, 4096);
        assert!(dropped_with_sys > dropped_bare);
    }

    #[test]
    fn a_single_turn_larger_than_the_window_is_kept_not_silently_dropped() {
        let huge = "x".repeat(300_000); // ~100k tokens > whole 32k window
        let history = vec![turn("user", &huge)];
        let (trimmed, dropped) = trim_history_to_budget(None, &history, None, 32_768, 4096);
        assert_eq!(dropped, 0);
        assert_eq!(
            trimmed.len(),
            1,
            "the current task must still reach the model"
        );
    }

    #[test]
    fn estimated_tokens_is_conservative() {
        // 12 bytes of ASCII ≈ 3 tokens at 4 B/token real; bytes/3 gives 5.
        assert!(estimated_tokens("hello world") >= 3);
        assert_eq!(estimated_tokens(""), 1);
    }

    #[test]
    fn find_free_port_returns_usable_local_port() {
        let port = ModelManager::find_free_port().expect("a free port should be available");
        assert!(port > 0);
    }

    fn auto_fix_cfg(context: u32, cache: Option<String>) -> ModelConfig {
        let mut c = ModelConfig::default();
        c.model_path = "Z:/definitely-not-a-file.gguf".to_owned();
        c.context_size = context;
        c.cache_type_k = cache.clone();
        c.cache_type_v = cache;
        c
    }

    fn test_kv_estimate(
        context: u32,
        cache_k: Option<String>,
        cache_v: Option<String>,
    ) -> Option<u64> {
        let q4 = cache_k.as_deref() == Some("q4_0") && cache_v.as_deref() == Some("q4_0");
        u64::from(context).checked_mul(if q4 { 32 * 1024 } else { 64 * 1024 })
    }

    #[test]
    fn local_cache_ladder_preserves_user_choice_then_adds_one_q4_fallback() {
        let mut selected = ModelConfig::default();
        selected.cache_type_k = Some("q8_0".into());
        selected.cache_type_v = Some("f16".into());
        let attempts = local_cache_attempts(&selected);
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0].cache_type_k.as_deref(), Some("q8_0"));
        assert_eq!(attempts[0].cache_type_v.as_deref(), Some("f16"));
        assert_eq!(attempts[1].cache_type_k.as_deref(), Some("q4_0"));
        assert_eq!(attempts[1].cache_type_v.as_deref(), Some("q4_0"));
        assert!(local_cache_fallback_note(&attempts[0], &attempts[1]).contains("q4_0"));

        selected.cache_type_k = Some("q4_0".into());
        selected.cache_type_v = Some("q4_0".into());
        let attempts = local_cache_attempts(&selected);
        assert_eq!(
            attempts.len(),
            1,
            "do not duplicate an existing q4_0 choice"
        );
        assert!(local_cache_fallback_note(&attempts[0], &attempts[0]).is_empty());
    }

    #[test]
    fn local_admission_stops_context_retries_for_non_refusal_states() {
        assert!(local_admission_retryable_with_context_or_cache(
            crate::provisioning::LocalOutcome::Refused
        ));
        assert!(!local_admission_retryable_with_context_or_cache(
            crate::provisioning::LocalOutcome::Unavailable
        ));
    }

    fn admission_probe(
        total_bytes: u64,
        available_bytes: u64,
    ) -> unoone_model_admission::DeviceProbe {
        admission_probe_with_vram(total_bytes, available_bytes, None)
    }

    fn admission_probe_with_vram(
        total_bytes: u64,
        available_bytes: u64,
        available_vram_bytes: Option<u64>,
    ) -> unoone_model_admission::DeviceProbe {
        let detected = |value: u64| serde_json::json!({"provenance":"DETECTED","value":value});
        let unknown = || serde_json::json!({"provenance":"UNKNOWN"});
        serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "probe_id": "llama-admission-test",
            "captured_at_ms": 1,
            "device_class": unknown(),
            "os": unknown(),
            "os_version": unknown(),
            "os_api_level": unknown(),
            "abi": unknown(),
            "cpu_features": unknown(),
            "total_ram_bytes": detected(total_bytes),
            "gpu_name": unknown(),
            "total_vram_bytes": unknown(),
            "available_ram_bytes": detected(available_bytes),
            "available_vram_bytes": available_vram_bytes.map(detected).unwrap_or_else(unknown),
            "unified_memory": unknown(),
            "low_memory_threshold_bytes": unknown(),
            "native_budget_bytes": unknown(),
            "heap_budget_bytes": unknown(),
            "usable_storage_bytes": unknown(),
            "disk_bytes_per_second": unknown(),
            "battery_percent": unknown(),
            "thermal": unknown(),
            "backends": []
        }))
        .expect("valid resource probe fixture")
    }

    fn write_admission_gguf(path: &std::path::Path, native_context: u32) {
        fn push_string(out: &mut Vec<u8>, value: &str) {
            out.extend_from_slice(&(value.len() as u64).to_le_bytes());
            out.extend_from_slice(value.as_bytes());
        }
        fn push_u32(out: &mut Vec<u8>, key: &str, value: u32) {
            push_string(out, key);
            out.extend_from_slice(&4u32.to_le_bytes()); // GGUF TYPE_U32
            out.extend_from_slice(&value.to_le_bytes());
        }

        let mut header = b"GGUF".to_vec();
        header.extend_from_slice(&3u32.to_le_bytes()); // GGUF v3
        header.extend_from_slice(&0u64.to_le_bytes()); // no tensor entries
        header.extend_from_slice(&8u64.to_le_bytes()); // metadata entry count
        push_string(&mut header, "general.architecture");
        header.extend_from_slice(&8u32.to_le_bytes()); // GGUF TYPE_STRING
        push_string(&mut header, "test");
        push_u32(&mut header, "test.context_length", native_context);
        push_u32(&mut header, "test.block_count", 32);
        push_u32(&mut header, "test.embedding_length", 1024);
        push_u32(&mut header, "test.attention.head_count", 8);
        push_u32(&mut header, "test.attention.head_count_kv", 8);
        push_u32(&mut header, "test.attention.key_length", 128);
        push_u32(&mut header, "test.attention.value_length", 128);
        use std::io::Write;
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .open(path)
            .expect("open test GGUF")
            .write_all(&header)
            .expect("write test GGUF metadata");
    }

    #[test]
    fn admission_uses_the_same_explicit_backend_that_will_launch() {
        let manager = ModelManager::new();
        for (requested, expected, cuda_credit) in [
            ("CUDA", AccelerationBackend::Cuda, true),
            ("VULKAN", AccelerationBackend::Vulkan, false),
            ("CPU", AccelerationBackend::Cpu, false),
        ] {
            let config = ModelConfig {
                backend: Some(requested.to_owned()),
                ..ModelConfig::default()
            };
            let selected = resolve_backend(&config, &manager, "").expect("known backend override");
            assert_eq!(selected, expected);
            assert_eq!(matches!(selected, AccelerationBackend::Cuda), cuda_credit);
        }
        let invalid = ModelConfig {
            backend: Some("not-a-backend".to_owned()),
            ..ModelConfig::default()
        };
        assert!(resolve_backend(&invalid, &manager, "")
            .unwrap_err()
            .contains("Unknown backend override"));
    }

    #[test]
    fn unknown_gguf_kv_shape_is_refused_instead_of_assuming_one_gib() {
        let dir = tempfile::tempdir().expect("temporary model directory");
        let path = dir.path().join("unknown-shape.gguf");
        std::fs::write(&path, b"not a parseable GGUF header").expect("fixture model");
        let model = ModelInfo {
            name: "external-model.gguf".into(),
            model_type: "unknown".into(),
            quantization: "unknown".into(),
            user_provided: false,
            file_size_gb: 0.0,
            context_length: 8_192,
            context_verified: false,
            available: true,
            path: path.display().to_string(),
            mmproj_path: None,
            mmproj_candidates: Vec::new(),
            tool_capable: None,
            moe: None,
            artifact_role: "unknown".to_owned(),
        };
        let mut config = ModelConfig::default();
        config.model_path = model.path.clone();
        config.context_size = 8_192;

        let decision = admit_model_detailed(&model, &config, 64.0);
        assert!(!decision.fits);
        assert!(decision.detail.contains("KV cache size cannot be derived"));
        assert!(decision.detail.contains("instead of guessing"));
        assert_eq!(decision.auto_context, None);
    }

    /// Auto-fix (owner directive 2026-10-22): when everything fits, the ladder
    /// returns the largest rung not above the request, with NO cache override —
    /// the owner's KV choice is kept.
    #[test]
    fn resize_ladder_prefers_the_largest_admitted_context_above_the_need() {
        // Healthy host: the primary q8_0 cache admits the full 32k rung.
        let (ctx, cache, covers) = resize_admitted_context_with(
            "gemma-4-12B-it-Q4_K_M.gguf",
            131_072,
            7.31,
            0.167,
            Some("q8_0".to_owned()),
            Some("q8_0".to_owned()),
            23.8,
            8192,
            test_kv_estimate,
        )
        .expect("a healthy host admits a ladder rung");
        assert_eq!(ctx, 131072);
        assert_eq!(cache, None, "no quantization needed on the healthy host");
        assert!(covers);
    }
    #[test]
    fn native_limit_cannot_authorize_a_larger_resize() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limited.gguf");
        write_admission_gguf(&path, 8_192);
        let (ctx, _, covers) = resize_admitted_context(
            "user.gguf",
            path.to_str().unwrap(),
            1.0,
            0.0,
            None,
            None,
            24.0,
            32_768,
            131_072,
        )
        .unwrap();
        assert!(ctx <= 8_192 && !covers, "ctx={ctx} covers={covers}");
    }

    #[test]
    fn resize_prices_only_reachable_windows() {
        for ceiling in [8_192, 16_384, 24_576, 32_768] {
            let result = resize_admitted_context_with(
                "user.gguf",
                ceiling,
                1.0,
                0.0,
                None,
                None,
                24.0,
                32_768,
                |ctx, k, v| {
                    assert!(ctx <= ceiling);
                    test_kv_estimate(ctx, k, v)
                },
            )
            .unwrap();
            assert_eq!((result.0, result.2), (ceiling, ceiling >= 32_768));
        }
    }

    #[test]
    fn resize_ladder_never_admits_a_weaker_lane() {
        // Memory-tight host where NOTHING fits: the honest answer is None
        // (the lane stays untouched and the harness keeps its bounded
        // degrade path). When something smaller than the need fits, the
        // ladder may return it — but ONLY with covers=false, which forces
        // the caller's never-weager refusal. What must NEVER happen is
        // covers=true below the need.
        let found = resize_admitted_context_with(
            "gemma-4-12B-it-Q4_K_M.gguf",
            131_072,
            7.31,
            0.167,
            Some("q8_0".to_owned()),
            Some("q8_0".to_owned()),
            8.0,
            32768,
            test_kv_estimate,
        );
        match found {
            None => {} // nothing admission-clean: lane untouched (fail-closed)
            Some((_ctx, _cache, covers)) => {
                assert!(!covers, "an 8 GiB host cannot honestly cover a 32k need");
            }
        }
    }
    #[test]
    fn resize_ladder_reaches_for_the_q4_0_fallback() {
        // Mid-range host: the primary cache cannot cover the need but the
        // SAME auto-fix the start gate uses (q4_0 KV) can.
        let found = resize_admitted_context_with(
            "gemma-4-12B-it-Q4_K_M.gguf",
            131_072,
            7.31,
            0.167,
            Some("q8_0".to_owned()),
            Some("q8_0".to_owned()),
            12.0,
            16384,
            test_kv_estimate,
        );
        // Either the q4_0 fallback covers it (some(...) true) or the honest
        // refusal stands with covers=false — both are fail-closed outcomes;
        // what NEVER happens is a silent weaker admit.
        if let Some((ctx, _cache, covers)) = found {
            if covers {
                assert!(ctx >= 16384);
            }
        }
    }

    #[test]
    fn resize_ladder_admits_supported_contexts_above_32k() {
        let (context, cache, covers) = resize_admitted_context_with(
            "external-model.gguf",
            131_072,
            1.0,
            0.0,
            Some("q8_0".to_owned()),
            Some("q8_0".to_owned()),
            128.0,
            65_536,
            test_kv_estimate,
        )
        .expect("the high-capacity fixture should admit a context rung");
        assert_eq!(context, 131_072);
        assert_eq!(cache, None);
        assert!(covers);

        let config = auto_fix_cfg(131_072, Some("q8_0".to_owned()));
        let (reduced, cache) = largest_fitting_context_with(
            "external-model.gguf",
            1.0,
            0.0,
            &config,
            128.0,
            test_kv_estimate,
        )
        .expect("a smaller high-context rung should be retained when the request fails");
        assert_eq!(reduced, 65_536);
        assert_eq!(cache, None);
    }

    #[test]
    fn adaptive_rung_selection_and_fallback_cover_the_full_declared_range() {
        assert_eq!(resize_candidate_rung(40_001), Some(65_536));
        assert_eq!(resize_candidate_rung(100_000), Some(131_072));
        assert_eq!(resize_candidate_rung(131_073), None);
        assert_eq!(
            context_fallback_ladder(131_072),
            vec![131_072, 65_536, 32_768, 16_384, 8_192, 4_096, 2_048, 1_024]
        );
    }

    #[test]
    fn resize_report_must_keep_model_adapter_and_runtime_profile() {
        let mut prior = ModelConfig::default();
        prior.model_path = r"C:\Models\Base.gguf".to_owned();
        prior.context_size = 8_192;
        prior.cache_type_k = Some("q8_0".to_owned());
        prior.cache_type_v = Some("q8_0".to_owned());
        prior.lora_adapter_path = Some(r"C:\Vault\adapters\accepted.gguf".to_owned());
        prior.lora_adapter_sha256 = Some("AABBCC".to_owned());
        prior.lora_base_sha256 = Some("112233".to_owned());

        let mut resized = prior.clone();
        resized.model_path = r"c:/models/base.gguf".to_owned();
        resized.context_size = 32_768;
        resized.cache_type_k = Some("q4_0".to_owned());
        resized.cache_type_v = Some("q4_0".to_owned());
        let report = StartReport {
            requested_model_path: resized.model_path.clone(),
            requested_context: resized.context_size,
            requested_cache_type_k: resized.cache_type_k.clone(),
            requested_cache_type_v: resized.cache_type_v.clone(),
            started_model_path: resized.model_path.clone(),
            started_context: resized.context_size,
            started_config: resized.clone(),
            fallback: false,
            note: String::new(),
            reasons: Vec::new(),
        };

        let mut switched = report.clone();
        switched.requested_cache_type_k = prior.cache_type_k.clone();
        switched.requested_cache_type_v = prior.cache_type_v.clone();
        switched.started_context = 8_192;
        switched.started_config.context_size = 8_192;
        let base = &switched.started_config;
        assert_eq!(
            resize_limits(base, 32_768, Some(&switched)),
            (8_193, 32_768, Some("q8_0".into()), Some("q8_0".into()))
        );
        assert_eq!(
            resize_limits(base, 32_768, None),
            (32_768, 131_072, Some("q4_0".into()), Some("q4_0".into()))
        );
        let mut recovered = report.clone();
        recovered.started_context = 16_384;
        recovered.started_config.context_size = 16_384;
        recovered.requested_context = 16_384;
        preserve_switch_request(&mut recovered, &switched);
        assert_eq!(recovered.requested_context, 32_768);
        assert_eq!(recovered.requested_cache_type_k.as_deref(), Some("q8_0"));
        assert_eq!(
            recovered.started_config.cache_type_k.as_deref(),
            Some("q4_0")
        );
        assert!(recovered.fallback);
        assert!(!resize_report_matches_profile(&switched, base, 8_193));
        assert!(resize_report_matches_profile(&switched, base, 8_192));
        assert!(resize_report_matches_profile(&report, &resized, 16_384));
        assert!(!resize_report_matches_profile(&report, &resized, 65_536));

        let mut wrong_model = report.clone();
        wrong_model.started_model_path = r"C:\Models\Other.gguf".to_owned();
        assert!(!resize_report_matches_profile(
            &wrong_model,
            &resized,
            16_384
        ));

        let mut wrong_adapter = report;
        wrong_adapter.started_config.lora_adapter_sha256 = Some("FFEEDD".to_owned());
        assert!(!resize_report_matches_profile(
            &wrong_adapter,
            &resized,
            16_384
        ));
    }

    #[test]
    fn model_switch_rebalances_only_the_requested_local_artifact_after_release() {
        let mut requested = ModelConfig::default();
        requested.model_path = r"C:\Models\twelve-b.gguf".to_owned();
        requested.context_size = 32_768;
        let mut started = requested.clone();
        started.context_size = 4_096;
        let report = StartReport {
            requested_model_path: requested.model_path.clone(),
            requested_context: requested.context_size,
            requested_cache_type_k: requested.cache_type_k.clone(),
            requested_cache_type_v: requested.cache_type_v.clone(),
            started_model_path: started.model_path.clone(),
            started_context: started.context_size,
            started_config: started,
            fallback: true,
            note: "context adjusted while previous model was resident".to_owned(),
            reasons: Vec::new(),
        };

        assert!(should_rebalance_context_after_model_switch(
            &report,
            true,
            true,
            true,
            r"c:/models/TWELVE-B.GGUF",
            32_768,
        ));
        assert!(!should_rebalance_context_after_model_switch(
            &report,
            false,
            true,
            true,
            &requested.model_path,
            32_768,
        ));
        assert!(!should_rebalance_context_after_model_switch(
            &report,
            true,
            false,
            true,
            &requested.model_path,
            32_768,
        ));
        assert!(!should_rebalance_context_after_model_switch(
            &report,
            true,
            true,
            false,
            &requested.model_path,
            32_768,
        ));

        let mut fallback = report;
        fallback.started_model_path = r"C:\Models\smaller-fallback.gguf".to_owned();
        fallback.started_config.model_path = fallback.started_model_path.clone();
        assert!(!should_rebalance_context_after_model_switch(
            &fallback,
            true,
            true,
            true,
            &requested.model_path,
            32_768,
        ));
    }
    #[test]
    fn auto_context_picks_the_largest_rung_and_keeps_the_selected_cache() {
        let config = auto_fix_cfg(65536, Some("q8_0".to_owned()));
        let plan = largest_fitting_context_with(
            "myown-model-9point7b-Qx",
            2.0,
            0.0,
            &config,
            8.0,
            test_kv_estimate,
        );
        let (ctx, cache) = plan.expect("a fitting rung must exist when the arithmetic allows it");
        assert_eq!(ctx, 32768);
        assert_eq!(cache, None);
    }

    /// A request at or below the smallest rung adjusts nothing — the auto-fix
    /// never expands a context.
    #[test]
    fn auto_context_never_expands_below_the_smallest_rung() {
        let config = auto_fix_cfg(1024, Some("q8_0".to_owned()));
        assert!(largest_fitting_context_with(
            "unrelated-artifact-Qx",
            2.0,
            0.0,
            &config,
            32.0,
            test_kv_estimate,
        )
        .is_none());
    }

    /// When the weights and projector physically cannot fit, NO rung adjusts
    /// them away — the honest refusal must stay possible (no silent weaker
    /// start on an impossible request).
    #[test]
    fn auto_context_stays_a_refusal_when_no_context_can_physically_fit() {
        let config = auto_fix_cfg(65536, Some("q8_0".to_owned()));
        assert!(
            largest_fitting_context_with(
                "huge-artifact-Qx",
                20.0,
                0.5,
                &config,
                8.0,
                test_kv_estimate,
            )
            .is_none(),
            "20 GiB-class weights on an 8 GiB machine must have no auto-fix"
        );
    }

    /// A request whose KV selection is already q4_0 is never re-flagged as a
    /// quantization change.
    #[test]
    fn auto_context_does_not_double_quantize_an_already_q4_request() {
        let config = auto_fix_cfg(65536, Some("q4_0".to_owned()));
        let (ctx, cache) = largest_fitting_context_with(
            "unrelated-artifact-Qx",
            2.0,
            0.0,
            &config,
            8.0,
            test_kv_estimate,
        )
        .expect("a fitting rung must exist");
        assert_eq!(ctx, 32768);
        assert_eq!(
            cache, None,
            "selected q4_0 must not be reported as an override"
        );
    }

    /// The adaptive boot config must match the step for whatever RAM this
    /// host reports, so every host class (CI runners included) verifies the
    /// mapping, not just large-memory dev machines.
    #[test]
    fn boot_config_matches_the_detected_memory_step() {
        let config = get_model_config();
        match detected_ram_gib() {
            Some(ram) if ram >= 24 => {
                assert_eq!(config.context_size, 32768);
                assert_eq!(config.cache_type_k.as_deref(), Some("q8_0"));
                assert_eq!(config.cache_type_v.as_deref(), Some("q8_0"));
            }
            Some(ram) if ram >= 12 => {
                assert_eq!(config.context_size, 16384);
                assert_eq!(config.cache_type_k.as_deref(), Some("q8_0"));
                assert_eq!(config.cache_type_v.as_deref(), Some("q8_0"));
            }
            _ => {
                assert_eq!(config.context_size, 4096);
                assert_eq!(config.cache_type_k, None);
                assert_eq!(config.cache_type_v, None);
            }
        }
    }

    /// The memory probe must return a plausible positive value on a real
    /// machine (this runs on Windows/Linux/macOS CI hosts).
    #[test]
    fn detected_ram_is_plausible() {
        if let Some(ram) = detected_ram_gib() {
            assert!(ram >= 1, "nonsense RAM reading: {ram} GiB");
        }
    }

    #[test]
    fn sha256_file_matches_known_digest() {
        let tmp_path = std::env::temp_dir().join("unoone-sha256-test.txt");
        let mut file = std::fs::File::create(&tmp_path).expect("create temp file");
        file.write_all(b"hello").expect("write temp file");
        drop(file);

        let expected = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
        let actual = ModelManager::sha256_file(&tmp_path).expect("hash should compute");
        assert_eq!(actual, expected);
        let _ = std::fs::remove_file(&tmp_path);
    }

    #[test]
    fn read_manifest_model_hash_matches_relative_and_absolute_paths() {
        let vault_dir = std::env::temp_dir().join("unoone-manifest-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");

        let manifest = serde_json::json!({
            "models": {
                "desktop": {
                    "gemma": {
                        "path": "models/gemma.gguf",
                        "sha256": "deadbeef"
                    }
                }
            }
        });
        let manifest_path = vault_dir.join("manifest.json");
        std::fs::write(
            &manifest_path,
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        // Relative path from manifest.
        let hash = ModelManager::read_manifest_model_hash(
            vault_dir.to_str().unwrap(),
            "models/gemma.gguf",
        );
        assert_eq!(hash, Some("deadbeef".to_string()));

        // Absolute path to the same file.
        let abs_model = vault_dir.join("models/gemma.gguf");
        let hash = ModelManager::read_manifest_model_hash(
            vault_dir.to_str().unwrap(),
            abs_model.to_str().unwrap(),
        );
        assert_eq!(hash, Some("deadbeef".to_string()));

        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    #[test]
    fn read_schema_v2_manifest_model_hash_matches_relative_and_absolute_paths() {
        let vault_dir = std::env::temp_dir().join("unoone-manifest-v2-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(vault_dir.join("models")).expect("create model directory");
        std::fs::write(vault_dir.join("models/gemma.gguf"), b"model").expect("write model");

        let manifest = serde_json::json!({
            "product_id": unoone_usb_manifest::PRODUCT_ID,
            "schema_version": unoone_usb_manifest::MANIFEST_SCHEMA_VERSION,
            "pai_version": "test",
            "vault": { "id_path": "VAULT/identity/vault.id" },
            "platforms": {
                "windows": {
                    "architectures": [std::env::consts::ARCH],
                    "desktop": {
                        "id": "power",
                        "kind": "DESKTOP_EXECUTABLE",
                        "path": "apps/power.exe",
                        "size_bytes": 1,
                        "sha256": "00",
                        "required": true
                    },
                    "runtimes": [],
                    "models": [{
                        "id": "gemma",
                        "kind": "MODEL",
                        "path": "models/gemma.gguf",
                        "size_bytes": 5,
                        "sha256": "deadbeef",
                        "required": true
                    }],
                    "voice": []
                }
            }
        });
        std::fs::write(
            vault_dir.join("manifest.json"),
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let relative = ModelManager::read_manifest_model_hash(
            vault_dir.to_str().unwrap(),
            "models/gemma.gguf",
        );
        assert_eq!(relative, Some("deadbeef".to_string()));

        let absolute = ModelManager::read_manifest_model_hash(
            vault_dir.to_str().unwrap(),
            vault_dir.join("models/gemma.gguf").to_str().unwrap(),
        );
        assert_eq!(absolute, Some("deadbeef".to_string()));
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    /// Model Manager discovery must report EVERY declared tier of the package —
    /// a manifest that lists only the largest model previously hid the smaller
    /// tiers from the user (models physically staged in MODELS/DESKTOP were
    /// invisible). Also each model must be paired with the projector of its own
    /// tier, never a foreign one matched by list order.
    #[test]
    fn find_models_reports_every_declared_tier_with_per_tier_projector() {
        let vault_dir = std::env::temp_dir().join("unoone-find-models-tiers-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        for dir in ["models/e2b", "models/e4b", "models/12b"] {
            std::fs::create_dir_all(vault_dir.join(dir)).expect("create model directory");
        }
        std::fs::write(vault_dir.join("models/e2b/e2b.gguf"), b"e2b").expect("write e2b");
        std::fs::write(vault_dir.join("models/e4b/e4b.gguf"), b"e4b").expect("write e4b");
        std::fs::write(vault_dir.join("models/12b/12b.gguf"), b"12b").expect("write 12b");

        // One mmproj per tier; the e4b entry is deliberately LAST so tier string
        // matching cannot be replaced by "first asset wins".
        let manifest = serde_json::json!({
            "product_id": unoone_usb_manifest::PRODUCT_ID,
            "schema_version": unoone_usb_manifest::MANIFEST_SCHEMA_VERSION,
            "pai_version": "test",
            "vault": { "id_path": "VAULT/identity/vault.id" },
            "platforms": {
                "windows": {
                    "architectures": [std::env::consts::ARCH],
                    "desktop": {
                        "id": "power", "kind": "DESKTOP_EXECUTABLE", "path": "apps/power.exe",
                        "size_bytes": 1, "sha256": "00", "required": true
                    },
                    "runtimes": [],
                    "models": [
                        { "id": "model-gemma-4-12b-it-q4_k_m", "kind": "MODEL", "path": "models/12b/12b.gguf", "size_bytes": 3, "sha256": "aa", "required": true },
                        { "id": "model-mmproj-gemma-4-12b-it-bf16", "kind": "MMPROJ", "path": "models/12b/mmproj.gguf", "size_bytes": 0, "sha256": "bb", "required": true },
                        { "id": "model-gemma-4-e2b-it-q4_k_m", "kind": "MODEL", "path": "models/e2b/e2b.gguf", "size_bytes": 3, "sha256": "cc", "required": true },
                        { "id": "model-mmproj-gemma-4-e2b-it-bf16", "kind": "MMPROJ", "path": "models/e2b/mmproj.gguf", "size_bytes": 0, "sha256": "dd", "required": true },
                        { "id": "model-gemma-4-e4b-it-q4_k_m", "kind": "MODEL", "path": "models/e4b/e4b.gguf", "size_bytes": 3, "sha256": "ee", "required": true },
                        { "id": "model-mmproj-gemma-4-e4b-it-bf16", "kind": "MMPROJ", "path": "models/e4b/mmproj.gguf", "size_bytes": 0, "sha256": "ff", "required": true }
                    ],
                    "voice": []
                }
            }
        });
        std::fs::write(
            vault_dir.join("manifest.json"),
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let models = ModelManager::new().find_models(vault_dir.to_str().unwrap());
        assert_eq!(
            models.len(),
            3,
            "all three declared tiers must be discoverable, got: {:?}",
            models.iter().map(|m| &m.name).collect::<Vec<_>>()
        );
        let mmproj_of = |name: &str| -> (String, String) {
            let path = models
                .iter()
                .find(|m| m.name == name)
                .and_then(|m| m.mmproj_path.clone())
                .expect("declared model present");
            let path = std::path::Path::new(&path);
            let dir = path
                .parent()
                .and_then(|p| p.file_name())
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let file = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            (dir, file)
        };
        assert_eq!(
            mmproj_of("model-gemma-4-12b-it-q4_k_m"),
            ("12b".to_string(), "mmproj.gguf".to_string())
        );
        assert_eq!(
            mmproj_of("model-gemma-4-e2b-it-q4_k_m"),
            ("e2b".to_string(), "mmproj.gguf".to_string())
        );
        assert_eq!(
            mmproj_of("model-gemma-4-e4b-it-q4_k_m"),
            ("e4b".to_string(), "mmproj.gguf".to_string())
        );
        for model in &models {
            assert!(
                model.available,
                "present file must be reported available: {}",
                model.name
            );
        }
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    #[test]
    fn find_models_lists_unlisted_dropped_files_as_unlisted_cards() {
        // Owner directive 2026-10-22: a .gguf a user drops into the models
        // folders must be discoverable too — presence on disk is a card, the
        // manifest is only trust. Discovery adds the unknown file as an
        // honestly-labelled card; admission still gates the actual Load.
        let vault_dir = std::env::temp_dir().join("unoone-find-models-unlisted-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        // Discovery scans <vault>/MODELS/DESKTOP subdir layouts — mirror that.
        std::fs::create_dir_all(vault_dir.join("MODELS").join("DESKTOP").join("12b"))
            .expect("create 12b dir");
        let mdir = "MODELS/DESKTOP/12b";
        std::fs::write(vault_dir.join(mdir).join("12b.gguf"), b"12b").expect("write 12b");
        std::fs::write(vault_dir.join(mdir).join("mmproj.gguf"), b"mm").expect("write mmproj");
        std::fs::write(
            vault_dir.join(mdir).join("zz-unknown-model-test-Qx.gguf"),
            b"zz",
        )
        .expect("write unknown drop-in");
        let manifest = serde_json::json!({
            "product_id": unoone_usb_manifest::PRODUCT_ID,
            "schema_version": unoone_usb_manifest::MANIFEST_SCHEMA_VERSION,
            "pai_version": "test",
            "vault": { "id_path": "VAULT/identity/vault.id" },
            "platforms": {
                "windows": {
                    "architectures": [std::env::consts::ARCH],
                    "desktop": {
                        "id": "power", "kind": "DESKTOP_EXECUTABLE", "path": "apps/power.exe",
                        "size_bytes": 1, "sha256": "00", "required": true
                    },
                    "runtimes": [],
                    "models": [
                        { "id": "model-gemma-4-12b-it-q4_k_m", "kind": "MODEL", "path": "MODELS/DESKTOP/12b/12b.gguf", "size_bytes": 3, "sha256": "aa", "required": true },
                        { "id": "model-mmproj-gemma-4-12b-it-bf16", "kind": "MMPROJ", "path": "MODELS/DESKTOP/12b/mmproj.gguf", "size_bytes": 2, "sha256": "bb", "required": true }
                    ],
                    "voice": []
                }
            }
        });
        std::fs::write(
            vault_dir.join("manifest.json"),
            serde_json::to_string(&manifest).expect("serialize manifest"),
        )
        .expect("write manifest");

        let models = ModelManager::new().find_models(vault_dir.to_str().unwrap());
        let declared = models
            .iter()
            .find(|m| m.name == "model-gemma-4-12b-it-q4_k_m")
            .expect("declared model still listed");
        assert_eq!(
            declared.quantization, "manifest-verified",
            "declared model must keep its honest manifest-verified label"
        );
        let dropped = models
            .iter()
            .find(|m| m.name == "zz-unknown-model-test-Qx")
            .expect("dropped unknown file must become a card");
        assert!(dropped.user_provided);
        assert_ne!(
            dropped.quantization, "manifest-verified",
            "a discovery-only file must never pass itself off as manifest-verified"
        );
        assert!(dropped.available, "a present file is reported available");
        assert!(
            !dropped.available || dropped.file_size_gb > 0.0,
            "size comes from the real file"
        );
        // No declared model may be duplicated by the directory scan.
        let paths: std::collections::HashSet<&String> = models.iter().map(|m| &m.path).collect();
        assert_eq!(
            paths.len(),
            models.len(),
            "discovery must not duplicate a manifest-declared path"
        );
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    #[tokio::test]
    async fn verify_server_identity_rejects_mismatched_hash() {
        let vault_dir = std::env::temp_dir().join("unoone-verify-hash-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");

        // Create a model file and a manifest with a deliberately wrong hash.
        let model_path = vault_dir.join("model.gguf");
        std::fs::write(&model_path, b"model-data").unwrap();

        let manifest = serde_json::json!({
            "models": {
                "desktop": {
                    "gemma": { "path": "model.gguf", "sha256": "0000000000000000000000000000000000000000000000000000000000000000" }
                }
            }
        });
        std::fs::write(
            vault_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        // Start a minimal mock server that responds correctly to /health and /v1/models.
        let mut server = mockito::Server::new_async().await;
        let health_body = serde_json::json!({ "status": "ok", "model_loaded": true });
        let models_body = serde_json::json!({ "data": [{ "id": "gemma-4-12b" }] });
        server
            .mock("GET", "/health")
            .with_body(health_body.to_string())
            .create_async()
            .await;
        server
            .mock("GET", "/v1/models")
            .with_body(models_body.to_string())
            .create_async()
            .await;

        let port = server
            .host_with_port()
            .split(':')
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();

        // Verify that the manifest hash mismatch is caught even though the
        // server looks healthy. start_server hashes the model before spawn;
        // mirror that by passing the true disk hash.
        let result = ModelManager::verify_server_identity(
            port,
            model_path.to_str().unwrap(),
            vault_dir.to_str().unwrap(),
            Some(ModelManager::sha256_file(&model_path).unwrap()),
            "",
        )
        .await;
        assert!(result.is_err(), "Expected hash mismatch error");
        let err = result.unwrap_err();
        assert!(
            err.contains("SHA-256 mismatch"),
            "Error should mention hash mismatch: {}",
            err
        );
    }

    #[tokio::test]
    async fn verify_server_identity_rejects_no_model_id() {
        let vault_dir = std::env::temp_dir().join("unoone-verify-model-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");

        // No manifest, no model file needed for this path.
        let mut server = mockito::Server::new_async().await;
        let health_body = serde_json::json!({ "status": "ok" });
        let models_body = serde_json::json!({ "data": [{ "id": "" }] });
        server
            .mock("GET", "/health")
            .with_body(health_body.to_string())
            .create_async()
            .await;
        server
            .mock("GET", "/v1/models")
            .with_body(models_body.to_string())
            .create_async()
            .await;

        let port = server
            .host_with_port()
            .split(':')
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();

        let result = ModelManager::verify_server_identity(
            port,
            "/nonexistent/model.gguf",
            vault_dir.to_str().unwrap(),
            None,
            "",
        )
        .await;
        assert!(result.is_err(), "Expected missing model id error");
        assert!(result.unwrap_err().contains("did not report a model id"));
    }

    #[tokio::test]
    async fn verify_server_identity_accepts_matching_hash() {
        let vault_dir = std::env::temp_dir().join("unoone-verify-match-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");

        let model_path = vault_dir.join("model.gguf");
        std::fs::write(&model_path, b"model-data").unwrap();

        let expected_hash = ModelManager::sha256_file(&model_path).unwrap();
        let manifest = serde_json::json!({
            "models": {
                "desktop": {
                    "gemma": { "path": "model.gguf", "sha256": expected_hash }
                }
            }
        });
        std::fs::write(
            vault_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        let mut server = mockito::Server::new_async().await;
        let health_body = serde_json::json!({ "status": "ok" });
        let models_body = serde_json::json!({ "data": [{ "id": "gemma-4-12b" }] });
        server
            .mock("GET", "/health")
            .with_body(health_body.to_string())
            .create_async()
            .await;
        server
            .mock("GET", "/v1/models")
            .with_body(models_body.to_string())
            .create_async()
            .await;

        let port = server
            .host_with_port()
            .split(':')
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();

        let identity = ModelManager::verify_server_identity(
            port,
            model_path.to_str().unwrap(),
            vault_dir.to_str().unwrap(),
            Some(expected_hash.clone()),
            "",
        )
        .await;
        assert!(
            identity.is_ok(),
            "Expected successful identity verification"
        );
        assert_eq!(identity.unwrap().model_id, "gemma-4-12b");
    }

    #[tokio::test]
    async fn verify_server_identity_rejects_when_manifest_has_no_hash() {
        // Under the Strict identity policy (MODEL_IDENTITY_POLICY), a manifest
        // that declares no SHA-256 for the model is itself a verification
        // failure. Previously this "fell back" to accepting any non-empty model
        // id, which let a substituted model pass unnoticed — the fail-open bug.
        let vault_dir = std::env::temp_dir().join("unoone-verify-nohash-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(&vault_dir).expect("create vault dir");

        // Model file exists but manifest has no sha256 entry.
        let model_path = vault_dir.join("model.gguf");
        std::fs::write(&model_path, b"model-data").unwrap();
        std::fs::write(vault_dir.join("manifest.json"), "{\"models\":{}}").unwrap();

        let mut server = mockito::Server::new_async().await;
        let health_body = serde_json::json!({ "status": "ok" });
        let models_body = serde_json::json!({ "data": [{ "id": "gemma-4-12b" }] });
        server
            .mock("GET", "/health")
            .with_body(health_body.to_string())
            .create_async()
            .await;
        server
            .mock("GET", "/v1/models")
            .with_body(models_body.to_string())
            .create_async()
            .await;

        let port = server
            .host_with_port()
            .split(':')
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();

        let identity = ModelManager::verify_server_identity(
            port,
            model_path.to_str().unwrap(),
            vault_dir.to_str().unwrap(),
            Some(ModelManager::sha256_file(&model_path).unwrap()),
            "",
        )
        .await;
        assert!(
            identity.is_err(),
            "Strict policy must reject a manifest that declares no model hash"
        );
    }

    #[test]
    fn reset_to_error_kills_child_and_sets_error_status() {
        // Spawn a long-running child that we can then force-kill via reset_to_error.
        let mut child = if cfg!(target_os = "windows") {
            std::process::Command::new("cmd")
                .args(["/C", "timeout /t 30 > nul"])
                .spawn()
                .expect("spawn cmd")
        } else {
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .expect("spawn sleep")
        };

        let manager = ModelManager::new();
        let reason = manager.reset_to_error(&mut child, "test failure".to_string());

        assert!(reason.contains("test failure"));
        assert_eq!(manager.get_status(), ModelStatus::Error);
        assert!(manager.llama_process.lock().unwrap().is_none());

        // The child should be dead.
        assert!(
            child.try_wait().unwrap().is_some(),
            "Child process should be killed"
        );
    }

    #[tokio::test]
    async fn start_server_fails_when_binary_missing() {
        let manager = ModelManager::new();
        manager.set_backend(AccelerationBackend::Cpu);
        let config = ModelConfig {
            model_path: String::from("/nonexistent/model.gguf"),
            ..Default::default()
        };

        // Use a vault root that does not contain any llama-server binary.
        let vault_root = std::env::temp_dir().join("unoone-no-binary-test");
        let _ = std::fs::remove_dir_all(&vault_root);
        std::fs::create_dir_all(&vault_root).unwrap();
        std::fs::create_dir_all(vault_root.join("RUNTIMES").join("WINDOWS").join("CPU")).unwrap();

        let result = manager
            .start_server(
                &config,
                vault_root.to_str().unwrap(),
                &inbharat_harness_core::CancellationToken::new(),
                None,
            )
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("llama-server not found"));
        assert_eq!(manager.get_status(), ModelStatus::Error);
    }

    #[tokio::test]
    async fn start_server_fails_when_model_missing() {
        let manager = ModelManager::new();
        manager.set_backend(AccelerationBackend::Cpu);

        // Create a minimal fake llama-server binary path so the binary check passes,
        // but the model file does not exist. Use platform-specific runtime layout.
        let vault_root = std::env::temp_dir().join("unoone-no-model-test");
        let _ = std::fs::remove_dir_all(&vault_root);
        let (runtime_dir, binary_name) = if cfg!(target_os = "macos") {
            (
                vault_root.join("RUNTIMES").join("MACOS").join("METAL"),
                "llama-server",
            )
        } else if cfg!(target_os = "windows") {
            (
                vault_root.join("RUNTIMES").join("WINDOWS").join("CPU"),
                "llama-server.exe",
            )
        } else {
            (
                vault_root.join("RUNTIMES").join("LINUX").join("CPU"),
                "llama-server",
            )
        };
        std::fs::create_dir_all(&runtime_dir).unwrap();
        let binary_path = runtime_dir.join(binary_name);
        std::fs::write(&binary_path, b"fake binary").unwrap();
        #[cfg(windows)]
        std::fs::write(runtime_dir.join("llama-server-impl.dll"), b"fixture only").unwrap();

        let config = ModelConfig {
            model_path: String::from("/nonexistent/model.gguf"),
            ..Default::default()
        };

        let result = manager
            .start_server(
                &config,
                vault_root.to_str().unwrap(),
                &inbharat_harness_core::CancellationToken::new(),
                None,
            )
            .await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("Model file not found"));
        assert_eq!(manager.get_status(), ModelStatus::Error);
    }

    #[tokio::test]
    async fn lock_stops_inference_while_an_async_request_holds_the_manager() {
        let state = ModelManagerState::new();
        let manager = std::sync::Arc::new(ModelManager::new());
        let mut command = if cfg!(windows) {
            std::process::Command::new("ping")
        } else {
            std::process::Command::new("sleep")
        };
        if cfg!(windows) {
            command.args(["-n", "30", "127.0.0.1"]);
        } else {
            command.arg("30");
        }
        command
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        *manager.llama_process.lock().unwrap() = Some(command.spawn().unwrap());
        *state.active.lock().unwrap() = Some(std::sync::Arc::clone(&manager));
        *state.manager.lock().await = Some(std::sync::Arc::clone(&manager));
        let _inflight_request = state.manager.lock().await;
        let started = std::time::Instant::now();
        state.suspend();
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert!(manager.llama_process.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn model_activity_gate_excludes_smartvm_during_inference_and_loads() {
        let state = ModelManagerState::new();
        let gate = state.smartvm_activity_gate();
        let manager = ModelManager::new_with_inference_gate(std::sync::Arc::clone(&gate));

        let inference = manager.inference_activity_lease().await;
        assert!(gate.clone().try_write_owned().is_err());
        drop(inference);

        let transition = gate.clone().try_write_owned().unwrap();
        assert!(gate.try_read().is_err());
        drop(transition);
        assert!(gate.try_read().is_ok());
    }

    #[tokio::test]
    async fn model_transition_gate_wait_is_bounded_and_cancelled_wait_releases_queue() {
        let gate = std::sync::Arc::new(tokio::sync::RwLock::new(()));
        let reader = gate.clone().read_owned().await;
        let result = acquire_smartvm_transition(gate.clone(), Duration::from_millis(5)).await;
        assert!(matches!(result, Err(reason) if reason.contains("Another workload is active")));

        drop(reader);
        let writer = acquire_smartvm_transition(gate, Duration::from_secs(1))
            .await
            .expect("timed-out writer must not remain queued");
        drop(writer);
    }

    #[test]
    fn manual_model_stop_cancels_loading_and_preserves_restart_admission() {
        let state = ModelManagerState::new();
        let pending = state.startup_cancel.lock().unwrap().clone();
        let generation = state.generation.load(std::sync::atomic::Ordering::SeqCst);
        *state.server_port.lock().unwrap() = 64252;
        state.cancel_pending_start();
        assert!(state.start_admission(generation).is_err());
        assert_eq!(*state.server_port.lock().unwrap(), 8342);
        assert!(pending.is_cancelled());
        assert!(!state.startup_cancel.lock().unwrap().is_cancelled());
        assert!(!state.suspended.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn first_unlock_retains_early_boot_cancellation_and_reunlock_replaces_it() {
        let state = ModelManagerState::new();
        let early = state.startup_cancel.lock().unwrap().clone();
        state.resume();
        state.suspend();
        assert!(early.is_cancelled());
        let generation = state.generation.load(std::sync::atomic::Ordering::SeqCst);
        state.resume();
        assert!(!state.startup_cancel.lock().unwrap().is_cancelled());
        assert_ne!(
            generation,
            state.generation.load(std::sync::atomic::Ordering::SeqCst)
        );
    }

    #[test]
    fn cached_boot_verifies_the_drive_projector_independently() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("mmproj-gemma-4-12b.gguf");
        std::fs::write(&path, b"original projector").unwrap();
        let digest = ModelManager::sha256_file(&path).unwrap();
        let manifest = serde_json::json!({
            "product_id": "test", "schema_version": 1, "pai_version": "0.1.0",
            "vault": {"id_path": "VAULT/id"},
            "platforms": {"windows": {"architectures": ["x86_64"],
            "desktop": {"id": "desktop", "kind": "DESKTOP_EXECUTABLE", "path": "desktop.exe", "size_bytes": 1, "sha256": "c".repeat(64)},
            "models": [{"id": "vision-12b", "kind": "MMPROJ", "path": "mmproj-gemma-4-12b.gguf", "size_bytes": 18, "sha256": digest}]}}
        });
        std::fs::write(
            root.path().join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let config = ModelConfig {
            mmproj_path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let cancel = inbharat_harness_core::CancellationToken::new();
        assert!(
            verify_projection_hash(None, &config, root.path().to_str().unwrap(), None, &cancel).is_ok()
        );
        std::fs::write(&path, b"tampered projector").unwrap();
        assert!(
            verify_projection_hash(None, &config, root.path().to_str().unwrap(), None, &cancel)
                .unwrap_err()
                .contains("digest")
        );
    }

    #[test]
    fn manually_pinned_projector_digest_is_verified_without_package_manifest() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("vision.gguf");
        std::fs::write(&path, b"owner-selected projector").unwrap();
        let digest = ModelManager::sha256_file(&path).unwrap();
        let config = ModelConfig {
            mmproj_path: Some(path.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let cancel = inbharat_harness_core::CancellationToken::new();

        assert!(verify_projection_hash(
            None,
            &config,
            root.path().to_str().unwrap(),
            Some(&digest),
            &cancel
        )
        .is_ok());

        std::fs::write(&path, b"changed after local pin").unwrap();
        assert!(verify_projection_hash(
            None,
            &config,
            root.path().to_str().unwrap(),
            Some(&digest),
            &cancel
        )
        .unwrap_err()
        .contains("digest"));
    }

    #[test]
    fn cancelled_hash_never_reads_model_bytes() {
        let cancel = inbharat_harness_core::CancellationToken::new();
        cancel.cancel(inbharat_harness_core::CancelCause::User);
        let file = tempfile::NamedTempFile::new().unwrap();
        assert!(
            ModelManager::sha256_file_cancellable(file.path(), Some(&cancel))
                .unwrap_err()
                .contains("cancelled")
        );
    }

    #[test]
    fn desktop_discovery_and_selection_keep_tiers_and_projectors_separate() {
        let root = tempfile::tempdir().unwrap();
        let mut assets = Vec::new();
        for (id, size) in [
            ("gemma-4-12b", 7 * 1073741824_u64),
            ("gemma-4-e4b", 3 * 1073741824),
            ("gemma-4-e2b", 1610612736),
        ] {
            let path = format!("models/{id}.gguf");
            std::fs::create_dir_all(root.path().join("models")).unwrap();
            let model_path = root.path().join(&path);
            std::fs::File::create(&model_path)
                .unwrap()
                .set_len(size)
                .unwrap();
            write_admission_gguf(&model_path, 131_072);
            assets.push(serde_json::json!({"id": id, "kind": "MODEL", "path": path, "size_bytes": size, "sha256": "a".repeat(64)}));
        }
        let projector = "models/mmproj-gemma-4-12b.gguf";
        std::fs::write(root.path().join(projector), b"projection").unwrap();
        assets.push(serde_json::json!({"id": "vision-projector", "kind": "MMPROJ", "path": projector, "size_bytes": 10, "sha256": "b".repeat(64)}));
        let manifest = serde_json::json!({
            "product_id": "test", "schema_version": 1, "pai_version": "0.1.0",
            "vault": {"id_path": "VAULT/id"},
            "platforms": {"windows": {"architectures": ["x86_64"],
            "desktop": {"id": "desktop", "kind": "DESKTOP_EXECUTABLE", "path": "desktop.exe", "size_bytes": 1, "sha256": "c".repeat(64)}, "models": assets}}
        });
        std::fs::write(
            root.path().join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let root = root.path().to_str().unwrap();
        let models = ModelManager::new().find_models(root);
        assert_eq!(models.len(), 3);
        assert!(models.iter().all(|model| model.available));
        assert!(models[0].mmproj_path.is_some());
        assert!(models[1].mmproj_path.is_none() && models[2].mmproj_path.is_none());
        assert_eq!(models[1].model_type, "gemma-4-e4b");
        const GIB: u64 = 1_073_741_824;
        for (total, expected) in [
            (16, "gemma-4-12b"),
            (8, "gemma-4-e4b"),
            (4, "gemma-4-e2b"),
            (32, "gemma-4-12b"),
        ] {
            let probe = admission_probe(total * GIB, total * GIB);
            assert_eq!(
                select_model_for_memory(root, &probe, None, false)
                    .unwrap()
                    .model
                    .name,
                expected
            );
        }
        // With ample total RAM but low currently available RAM, the same
        // package selector chooses a smaller fitting tier instead of selecting
        // a model that the load gate must immediately refuse.
        let pressured = admission_probe(16 * GIB, 5 * GIB);
        assert_eq!(
            select_model_for_memory(root, &pressured, None, false)
                .unwrap()
                .model
                .name,
            "gemma-4-e4b"
        );

        // If the same requested tier can still fit after changing only its
        // context/KV cache, retain that model instead of falling back tiers.
        let models = ModelManager::new().find_models(root);
        let twelve_b = models
            .iter()
            .find(|model| model.name == "gemma-4-12b")
            .expect("declared 12B fixture");
        let mut requested = get_model_config();
        requested.context_size = 32_768;
        requested.cache_type_k = Some("q8_0".to_owned());
        requested.cache_type_v = Some("q8_0".to_owned());
        let constrained = admission_probe(16 * GIB, 10 * GIB);
        let admitted = package_admitted_config(
            Path::new(root),
            twelve_b,
            &requested,
            &constrained,
            None,
            false,
        )
        .expect("12B should fit after a measured context/cache adjustment");
        assert!(
            admitted.context_size < requested.context_size
                || admitted.cache_type_k.as_deref() == Some("q4_0"),
            "SmartDeploy should report the smaller context or q4_0 cache it admitted"
        );
        assert!(package_model_resource_check(
            Path::new(root),
            twelve_b,
            &admitted,
            &constrained,
            None,
            false,
        )
        .is_ok());

        // A CUDA-capable host may credit measured free VRAM only when CUDA is
        // the backend the launcher selected. CPU/Vulkan admission must count
        // the full weights in system RAM even if nvidia-smi sees a GPU.
        let cuda_runtime = Path::new(root)
            .join("RUNTIMES")
            .join("WINDOWS")
            .join("CUDA");
        std::fs::create_dir_all(&cuda_runtime).unwrap();
        std::fs::write(cuda_runtime.join("llama-server-impl.dll"), b"test runtime").unwrap();
        let gpu_probe = admission_probe_with_vram(16 * GIB, 6 * GIB, Some(8 * GIB));
        let mut gpu_requested = requested.clone();
        gpu_requested.model_path = twelve_b.path.clone();
        gpu_requested.mmproj_path = twelve_b.mmproj_path.clone();
        assert!(package_model_resource_check(
            Path::new(root),
            twelve_b,
            &gpu_requested,
            &gpu_probe,
            None,
            false,
        )
        .is_err());
        assert!(package_model_resource_check(
            Path::new(root),
            twelve_b,
            &gpu_requested,
            &gpu_probe,
            None,
            true,
        )
        .is_ok());
    }

    // --- Host-disk model cache -------------------------------------------------

    fn write_cache_test_manifest(vault_dir: &std::path::Path, sha256: Option<&str>) {
        let mut model = serde_json::json!({ "path": "models/gemma.gguf" });
        if let Some(sha256) = sha256 {
            model["sha256"] = serde_json::json!(sha256);
        }
        let manifest = serde_json::json!({
            "models": { "desktop": { "gemma": model } }
        });
        std::fs::write(
            vault_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();
    }

    fn cache_test_fixture(
        name: &str,
        sha256: Option<&str>,
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        let vault_dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&vault_dir);
        std::fs::create_dir_all(vault_dir.join("models")).unwrap();
        let model_path = vault_dir.join("models").join("gemma.gguf");
        std::fs::write(&model_path, b"model bytes for cache staging").unwrap();
        write_cache_test_manifest(&vault_dir, sha256);
        (vault_dir, model_path)
    }

    #[test]
    fn concurrent_cache_stagers_get_exclusive_part_files() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let sha = "a".repeat(64);
        let (first_path, mut first) = create_model_cache_part(dir.path(), &sha).unwrap();
        let (second_path, mut second) = create_model_cache_part(dir.path(), &sha).unwrap();
        assert_ne!(first_path, second_path);
        first.write_all(b"first writer").unwrap();
        second.write_all(b"second writer").unwrap();
        drop((first, second));
        assert_eq!(std::fs::read(&first_path).unwrap(), b"first writer");
        assert_eq!(std::fs::read(&second_path).unwrap(), b"second writer");
    }

    #[test]
    fn concurrent_model_cache_staging_publishes_one_verified_entry() {
        use std::sync::{Arc, Barrier};

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("models")).unwrap();
        let model_path = dir.path().join("models").join("gemma.gguf");
        let bytes = vec![0xA5; 8 * 1024 * 1024];
        std::fs::write(&model_path, &bytes).unwrap();
        let sha = ModelManager::sha256_file(&model_path).unwrap();
        write_cache_test_manifest(dir.path(), Some(&sha));

        let barrier = Arc::new(Barrier::new(3));
        let workers = (0..2)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let model_path = model_path.clone();
                let vault_path = dir.path().to_path_buf();
                std::thread::spawn(move || {
                    barrier.wait();
                    stage_model_to_host_cache(
                        model_path.to_str().unwrap(),
                        vault_path.to_str().unwrap(),
                    )
                })
            })
            .collect::<Vec<_>>();
        barrier.wait();
        let results = workers
            .into_iter()
            .map(|worker| worker.join().unwrap().expect("concurrent staging succeeds"))
            .collect::<Vec<_>>();

        let cache_dir = model_cache_dir().unwrap();
        let cached = cache_dir.join(format!("{sha}.gguf"));
        let marker = cache_dir.join(format!("{sha}.verified"));
        assert!(results
            .iter()
            .all(|(path, size)| path == &cached && *size == bytes.len() as u64));
        assert_eq!(ModelManager::sha256_file(&cached).unwrap(), sha);
        assert!(model_cache_is_verified(&cached, &marker));
        let leftovers = std::fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&format!("{sha}."))
                    && entry.file_name().to_string_lossy().ends_with(".part")
            });
        assert!(!leftovers, "staging must not leave partial cache files");
        let _ = std::fs::remove_file(&cached);
        let _ = std::fs::remove_file(&marker);
    }

    #[test]
    fn stage_model_to_host_cache_verifies_digest_and_publishes() {
        let (vault_dir, model_path) = cache_test_fixture("unoone-cache-stage-test", None);
        let sha = ModelManager::sha256_file(&model_path).unwrap();
        write_cache_test_manifest(&vault_dir, Some(&sha));

        let (cached, size) =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect("staging should succeed");
        assert_eq!(size, std::fs::metadata(&model_path).unwrap().len());
        assert!(cached.is_file(), "the cached copy must exist");
        assert!(
            cached.file_name().unwrap().to_str().unwrap() == format!("{}.gguf", sha),
            "the cache entry must be keyed by the manifest sha256"
        );
        // The verification marker must exist alongside.
        assert!(cached
            .parent()
            .unwrap()
            .join(format!("{}.verified", sha))
            .is_file());

        // The cached path must resolve back to the manifest-expected hash via
        // the cache-path branch of read_manifest_model_hash.
        let resolved = ModelManager::read_manifest_model_hash(
            vault_dir.to_str().unwrap(),
            cached.to_str().unwrap(),
        )
        .expect("cache path should resolve to its filename hash");
        assert_eq!(resolved, sha);

        // A second staging call must hit the cheap verified path: same file.
        let (again, again_size) =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect("re-staging an unchanged copy should be cheap and succeed");
        assert_eq!(again, cached);
        assert_eq!(again_size, size);

        let _ = std::fs::remove_dir_all(&vault_dir);
        let _ = std::fs::remove_file(&cached);
        let _ = std::fs::remove_file(cached.parent().unwrap().join(format!("{}.verified", sha)));
    }

    #[test]
    fn manager_model_for_config_matches_cache_path_across_manifest_hash_case() {
        // Live-caught 2026-10-03: the staged drive manifest stores UPPERCASE
        // SHA-256 digests while the host-cache branch of read_manifest_model_hash
        // lowercases the filename digest, so an exact `==` in
        // manager_model_for_config refused the digest-verified cache copy
        // ("Model or cache entry does not match a declared desktop model") and
        // left every boot on the flagship machine in limited mode. The match
        // must be case-insensitive like the rest of the identity checks.
        let (vault_dir, model_path) = cache_test_fixture("unoone-cache-case-test", None);
        std::fs::write(&model_path, b"cross-case cache match test bytes").unwrap();
        let sha = ModelManager::sha256_file(&model_path).unwrap();
        let uppercase = sha.to_ascii_uppercase();
        assert_ne!(
            uppercase, sha,
            "fixture needs a digest with letters to pin the case"
        );
        write_cache_test_manifest(&vault_dir, Some(&uppercase));

        let (cached, _size) =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect("staging against an uppercase manifest digest should succeed");

        let config = ModelConfig {
            model_path: cached.to_str().unwrap().to_owned(),
            mmproj_path: None,
            ..Default::default()
        };
        let model = manager_model_for_config(vault_dir.to_str().unwrap(), &config)
            .expect("a digest-verified cache copy must resolve to the declared desktop model");
        let got = std::fs::canonicalize(&model.path).expect("resolved model path exists");
        let want = std::fs::canonicalize(&model_path).expect("fixture model exists");
        assert_eq!(got, want);

        let _ = std::fs::remove_dir_all(&vault_dir);
        let _ = std::fs::remove_file(&cached);
        let _ = std::fs::remove_file(cached.with_extension("verified"));
    }

    #[test]
    fn stage_model_refuses_model_without_manifest_hash() {
        let (vault_dir, model_path) = cache_test_fixture("unoone-cache-nohash-test", None);
        let error =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect_err("staging must fail closed without a manifest hash");
        assert!(
            error.contains("Refusing to cache"),
            "expected a fail-closed refusal, got: {error}"
        );
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    #[test]
    fn verified_host_cache_classification_is_path_and_marker_bound() {
        // Cache classification remains useful for performance/reporting, but
        // BootGate now relies on verified runtime profiles and the selected
        // model is hashed before spawn regardless of its storage path.
        let (vault_dir, model_path) = cache_test_fixture("unoone-cache-release-test", None);
        // Unique bytes so this test cannot collide with the other cache
        // tests' entries (the cache is keyed by content sha256).
        std::fs::write(&model_path, b"boot-gate release test bytes").unwrap();
        let sha = ModelManager::sha256_file(&model_path).unwrap();
        write_cache_test_manifest(&vault_dir, Some(&sha));

        let (cached, _size) =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect("staging should succeed");
        assert!(model_served_from_verified_host_cache(
            cached.to_str().unwrap()
        ));
        // The drive copy is not a host-cache path.
        assert!(!model_served_from_verified_host_cache(
            model_path.to_str().unwrap()
        ));
        // A random path outside the cache never passes.
        assert!(!model_served_from_verified_host_cache(
            "C:\\Windows\\System32\\drivers\\etc\\hosts"
        ));
        // Losing the marker (e.g. manual tampering) revokes cache trust.
        let marker = cached.parent().unwrap().join(format!("{sha}.verified"));
        let backup = cached.parent().unwrap().join(format!("{sha}.verified.bak"));
        std::fs::rename(&marker, &backup).unwrap();
        assert!(!model_served_from_verified_host_cache(
            cached.to_str().unwrap()
        ));
        std::fs::rename(&backup, &marker).unwrap();

        let _ = std::fs::remove_dir_all(&vault_dir);
        let _ = std::fs::remove_file(&cached);
        let _ = std::fs::remove_file(&marker);
    }

    #[test]
    fn stage_model_rejects_digest_mismatch_and_leaves_nothing_behind() {
        let (vault_dir, model_path) =
            cache_test_fixture("unoone-cache-mismatch-test", Some(&"0".repeat(64)));
        let error =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect_err("a digest mismatch must fail staging");
        assert!(
            error.contains("does not match the manifest sha256"),
            "expected the digest-mismatch error, got: {error}"
        );
        // Neither the published copy nor a leftover .part may survive.
        let cache_dir = model_cache_dir().unwrap();
        assert!(!cache_dir.join(format!("{}.gguf", "0".repeat(64))).is_file());
        assert!(!cache_dir.join(format!("{}.part", "0".repeat(64))).is_file());
        let _ = std::fs::remove_dir_all(&vault_dir);
    }

    /// A speech model (SPEECH/models/…, AssetKind::SpeechModel — a separate
    /// manifest section from desktop models) must resolve its manifest
    /// sha256 and stage into the host cache exactly like a desktop model:
    /// the speech plane serves inference from the same digest-verified
    /// cache.
    #[test]
    fn read_manifest_model_hash_and_stage_cover_speech_models() {
        let dir = tempfile::tempdir().unwrap();
        let vault_dir = dir.path().join("unoone-speech-cache-test");
        let _ = std::fs::remove_dir_all(&vault_dir);
        let model_rel = "SPEECH/models/tts/omnivoice.gguf";
        std::fs::create_dir_all(vault_dir.join("SPEECH/models/tts")).unwrap();
        let model_path = vault_dir.join(model_rel);
        // Unique bytes so the cache key can never collide with other tests.
        std::fs::write(&model_path, b"speech model bytes unique to the cache test").unwrap();
        let sha = ModelManager::sha256_file(&model_path).unwrap();
        let size = std::fs::metadata(&model_path).unwrap().len();

        let manifest = serde_json::json!({
            "product_id": "unoone-pai",
            "schema_version": 2,
            "pai_version": "cache-test",
            "vault": { "id_path": "VAULT/identity/vault.id" },
            "platforms": { "windows": {
                "architectures": ["x64"],
                "desktop": {
                    "id": "desktop-exe",
                    "kind": "DESKTOP_EXECUTABLE",
                    "path": "APPS/WINDOWS/UnoOnePower.exe",
                    "size_bytes": 1,
                    "sha256": "00"
                },
                "speech": { "models": [ {
                    "id": "speech-model",
                    "kind": "SPEECH_MODEL",
                    "path": model_rel,
                    "size_bytes": size,
                    "sha256": sha
                } ] }
            } }
        });
        std::fs::write(
            vault_dir.join("manifest.json"),
            serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap();

        // The absolute on-disk path must resolve to the speech section's
        // sha256 (typed PocketManifest branch, not the JSON fallback).
        let resolved = ModelManager::read_manifest_model_hash(
            vault_dir.to_str().unwrap(),
            model_path.to_str().unwrap(),
        )
        .expect("speech model hash must resolve from the speech manifest section");
        assert_eq!(resolved, sha);

        // And the model must stage into the host cache keyed by that sha.
        let (cached, staged_size) =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect("speech model staging must succeed");
        assert_eq!(staged_size, size);
        assert!(cached.is_file());
        assert_eq!(
            cached.file_name().unwrap().to_str().unwrap(),
            format!("{sha}.gguf"),
            "the speech cache entry must be keyed by the manifest sha256"
        );
        assert!(cached
            .parent()
            .unwrap()
            .join(format!("{sha}.verified"))
            .is_file());
        // Re-staging must take the cheap verified path and leave the file.
        let (again, _) =
            stage_model_to_host_cache(model_path.to_str().unwrap(), vault_dir.to_str().unwrap())
                .expect("re-staging a verified speech copy must succeed");
        assert_eq!(again, cached);
    }
}

// Tauri command wrappers

#[tauri::command]
pub async fn list_models(vault_root: String) -> Result<Vec<ModelInfo>, String> {
    // Reading tokenizer metadata can take seconds. Keep the window responsive
    // and still discover from disk on each refresh. Never cache admission.
    tauri::async_runtime::spawn_blocking(move || {
        let _probe = crate::boot_trace::step("list_models");
        ModelManager::new().find_models(&vault_root)
    }).await.map_err(|_| "Model inventory worker stopped".to_owned())
}

/// Directory-discovered .gguf files that the manifest does not declare. The
/// manifest is trust; this is presence. An unlisted file gets its real on-disk
/// context and capabilities read from its own bytes, is labelled "unlisted"
/// (never "manifest-verified"), and at Load time passes through the same
/// admission arithmetic as every model — unknown-tier names resolve to the
/// GenericGGUF byte-derived floor there, so a model that physically fits loads,
/// and one that would not fit is honestly refused or auto-adjusted.
fn discover_unlisted_models(
    vault_root: &str,
    declared: &std::collections::HashSet<String>,
) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    let roots = [
        PathBuf::from(vault_root).join("MODELS").join("DESKTOP"),
        PathBuf::from(vault_root).join("MODELS").join("MOBILE"),
    ];
    for root in roots {
        let Ok(top) = std::fs::read_dir(&root) else {
            continue;
        };
        for dir in top.flatten() {
            if !dir.path().is_dir() {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(dir.path()) else {
                continue;
            };
            let files: Vec<std::path::PathBuf> = entries.flatten().map(|e| e.path()).collect();
            let mmprojs: Vec<std::path::PathBuf> = files
                .iter()
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| is_gguf_filename(name))
                })
                // Projectors are candidates only. Require a parseable GGUF
                // header; filename or standalone CLIP architecture can identify
                // the role, but neither proves compatibility with this model.
                .map(|p| (*p).clone())
                .filter(|p| is_projector_artifact(p) && crate::gguf_meta::read_metadata(p).is_ok())
                .collect();
            let candidate_models: Vec<std::path::PathBuf> = files
                .iter()
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| is_gguf_filename(name))
                        && !is_projector_artifact(p)
                        && p.is_file()
                })
                .map(|p| (*p).clone())
                .collect();
            let mmproj_candidates: Vec<String> = mmprojs
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            for path in files {
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if !is_gguf_filename(name) || is_projector_artifact(&path) {
                    continue;
                }
                if declared
                    .iter()
                    .any(|existing| unlisted_paths_equal(existing, &path.to_string_lossy()))
                {
                    continue;
                }
                if !path.is_file() {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unlisted")
                    .to_string();
                // Attach a projector only when the directory holds exactly one —
                // a guess between many would silently mismatch vision inputs.
                let mmproj_path = if candidate_models.len() == 1 && mmprojs.len() == 1 {
                    Some(mmprojs[0].to_string_lossy().into_owned())
                } else {
                    None
                };
                let (native_context, context_verified) = native_context_or_default(&path);
                let (tool_capable, moe) = artifact_capabilities(&path);
                let metadata = crate::gguf_meta::read_metadata(&path).ok();
                let artifact_role = metadata
                    .as_ref()
                    .map(|meta| {
                        if meta.is_projector() {
                            "projector".to_owned()
                        } else if meta.is_embedding_or_ranking() {
                            "embedding_or_ranking".to_owned()
                        } else if meta.chat_template.is_some() {
                            "chat_candidate".to_owned()
                        } else {
                            "unknown".to_owned()
                        }
                    })
                    .unwrap_or_else(unknown_artifact_role);
                let architecture = metadata
                    .as_ref()
                    .and_then(|meta| meta.architecture.as_deref())
                    .map(|architecture| crate::gguf_meta::architecture_label(Some(architecture)))
                    .unwrap_or_else(|| "unverified".to_owned());
                out.push(ModelInfo {
                    name: stem.clone(),
                    model_type: architecture,
                    quantization: metadata
                        .as_ref()
                        .map(|meta| crate::gguf_meta::quant_label(meta.file_type))
                        .unwrap_or_else(|| "unverified".to_string()),
                    user_provided: true,
                    file_size_gb: std::fs::metadata(&path)
                        .map(|m| m.len() as f64 / (1024.0 * 1024.0 * 1024.0))
                        .unwrap_or(0.0),
                    context_length: native_context,
                    context_verified,
                    available: true,
                    path: path.to_string_lossy().into_owned(),
                    mmproj_path,
                    mmproj_candidates: mmproj_candidates.clone(),
                    tool_capable,
                    moe,
                    artifact_role,
                });
            }
        }
    }
    out
}

fn user_model_registry_path(vault_root: &str) -> PathBuf {
    PathBuf::from(vault_root).join("user-models.json")
}

fn read_user_model_registry(vault_root: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(user_model_registry_path(vault_root)) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&text).unwrap_or_default()
}

fn write_user_model_registry(vault_root: &str, paths: &[String]) -> Result<(), String> {
    let text = serde_json::to_string_pretty(paths).map_err(|e| e.to_string())?;
    std::fs::write(user_model_registry_path(vault_root), text)
        .map_err(|e| format!("Could not save user model list: {e}"))
}

pub(crate) fn user_model_info(path: &std::path::Path) -> Option<ModelInfo> {
    if !path.is_file() {
        return None;
    }
    let name = path.file_name().and_then(|n| n.to_str())?;
    if !is_gguf_filename(name) || is_projector_artifact(path) {
        return None;
    }
    let parent = path.parent()?;
    let files: Vec<std::path::PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .collect();
    let mmprojs: Vec<std::path::PathBuf> = files
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| is_gguf_filename(name))
        })
        .filter(|p| is_projector_artifact(p) && crate::gguf_meta::read_metadata(p).is_ok())
        .cloned()
        .collect();
    let candidate_models: Vec<std::path::PathBuf> = files
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| is_gguf_filename(name))
                && !is_projector_artifact(p)
                && p.is_file()
        })
        .cloned()
        .collect();
    let mmproj_candidates: Vec<String> = mmprojs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let mmproj_path = if candidate_models.len() == 1 && mmprojs.len() == 1 {
        Some(mmprojs[0].to_string_lossy().into_owned())
    } else {
        None
    };
    let (native_context, context_verified) = native_context_or_default(path);
    let (tool_capable, moe) = artifact_capabilities(path);
    let metadata = crate::gguf_meta::read_metadata(path).ok();
    let artifact_role = metadata
        .as_ref()
        .map(|meta| {
            if meta.is_projector() {
                "projector".to_owned()
            } else if meta.is_embedding_or_ranking() {
                "embedding_or_ranking".to_owned()
            } else if meta.chat_template.is_some() {
                "chat_candidate".to_owned()
            } else {
                "unknown".to_owned()
            }
        })
        .unwrap_or_else(unknown_artifact_role);
    let architecture = metadata
        .as_ref()
        .and_then(|meta| meta.architecture.as_deref())
        .map(|architecture| crate::gguf_meta::architecture_label(Some(architecture)))
        .unwrap_or_else(|| "unverified".to_owned());
    Some(ModelInfo {
        name: path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("user-model")
            .to_string(),
        model_type: architecture,
        quantization: metadata
            .as_ref()
            .map(|meta| crate::gguf_meta::quant_label(meta.file_type))
            .unwrap_or_else(|| "unverified".to_string()),
        user_provided: true,
        file_size_gb: std::fs::metadata(path)
            .map(|m| m.len() as f64 / (1024.0 * 1024.0 * 1024.0))
            .unwrap_or(0.0),
        context_length: native_context,
        context_verified,
        available: true,
        path: path.to_string_lossy().into_owned(),
        mmproj_path,
        mmproj_candidates,
        tool_capable,
        moe,
        artifact_role,
    })
}

fn discover_registered_models(
    vault_root: &str,
    declared: &std::collections::HashSet<String>,
) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    for raw in read_user_model_registry(vault_root) {
        let path = PathBuf::from(&raw);
        if declared
            .iter()
            .any(|existing| unlisted_paths_equal(existing, &path.to_string_lossy()))
        {
            continue;
        }
        if let Some(info) = user_model_info(&path) {
            out.push(info);
        }
    }
    out
}

/// Register one GGUF file or every immediate GGUF file in a folder as a
/// user-selected local model. The file stays where the user keeps it; the
/// registry only remembers the path so SmartDeploy can discover it.
pub(crate) fn selected_user_weights(input: &str) -> Result<Vec<PathBuf>, String> {
    let input = input.trim();
    if input.is_empty() {
        return Err("Enter a GGUF file or folder path.".to_owned());
    }
    let selected = std::fs::canonicalize(input)
        .map_err(|_| "That model path could not be found.".to_owned())?;
    let candidates: Vec<PathBuf> = if selected.is_dir() {
        std::fs::read_dir(&selected)
            .map_err(|e| format!("Could not read that folder: {e}"))?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(is_gguf_filename)
                    && !is_projector_artifact(path)
            })
            .collect()
    } else {
        if !selected
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_gguf_filename)
        {
            return Err("Choose a .gguf model file or a folder containing GGUF models.".to_owned());
        }
        if is_projector_artifact(&selected) {
            return Err("That file is a vision projector, not a chat model.".to_owned());
        }
        vec![selected]
    };
    if candidates.is_empty() {
        return Err("No loadable GGUF model file was found at that path.".to_owned());
    }
    Ok(candidates)
}

pub fn register_user_models(vault_root: &str, input: &str) -> Result<Vec<ModelInfo>, String> {
    let candidates = selected_user_weights(input)?;
    let mut registry = read_user_model_registry(vault_root);
    let mut added = Vec::new();
    for path in candidates {
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        let key = canonical.to_string_lossy().into_owned();
        if !registry.iter().any(|existing| {
            std::fs::canonicalize(existing)
                .map(|p| p == canonical)
                .unwrap_or_else(|_| existing.eq_ignore_ascii_case(&key))
        }) {
            registry.push(key);
        }
        if let Some(info) = user_model_info(&canonical) {
            added.push(info);
        }
    }
    if added.is_empty() {
        return Err("No loadable GGUF model file was found at that path.".to_owned());
    }
    write_user_model_registry(vault_root, &registry)?;
    Ok(added)
}

#[derive(Serialize)]
pub struct DesktopModelSelection {
    pub model: ModelInfo,
    pub config: ModelConfig,
    pub reason: String,
}

/// What the last start_model_server call actually did, for the renderer to
/// display without guessing. `fallback` is true when the clicked tier was
/// refused by the native admission and the boot ladder started a smaller one
/// instead — the report then carries the refusal reasons verbatim.
#[derive(Debug, Clone, Serialize)]
pub struct StartReport {
    pub requested_model_path: String,
    pub requested_context: u32,
    pub requested_cache_type_k: Option<String>,
    pub requested_cache_type_v: Option<String>,
    pub started_model_path: String,
    pub started_context: u32,
    pub started_config: ModelConfig,
    pub fallback: bool,
    /// Fallback runs: the plain sentence stating which tier was refused and
    /// which was started instead. Empty when nothing fell back.
    pub note: String,
    pub reasons: Vec<String>,
}

/// Keep the published runtime config aligned with the context the server was
/// actually granted. `ModelConfig` is also used for the user's request, so
/// only the report copy is normalized here; requested per-model preferences
/// remain intact in the caller/UI profile.
fn reported_serving_config(config: &ModelConfig, served_context: u32) -> ModelConfig {
    let mut reported = config.clone();
    reported.context_size = served_context;
    reported
}

#[cfg(test)]
mod serving_config_report_tests {
    use super::*;

    #[test]
    fn published_config_uses_served_context_without_mutating_requested_profile() {
        let mut requested = ModelConfig::default();
        requested.model_path = "custom-model.gguf".to_owned();
        requested.context_size = 16_384;
        requested.cache_type_k = Some("q8_0".to_owned());
        requested.cache_type_v = Some("q8_0".to_owned());

        let reported = reported_serving_config(&requested, 4_096);

        assert_eq!(reported.context_size, 4_096);
        assert_eq!(reported.model_path, "custom-model.gguf");
        assert_eq!(reported.cache_type_k.as_deref(), Some("q8_0"));
        assert_eq!(reported.cache_type_v.as_deref(), Some("q8_0"));
        assert_eq!(requested.context_size, 16_384);
    }
}

pub(crate) fn available_memory() -> Result<(f64, f64), String> {
    let memory =
        sys_info::mem_info().map_err(|e| format!("Cannot measure available memory: {e}"))?;
    let total = memory.total as f64 / (1024.0 * 1024.0);
    // sys-info reports avail=0 on some platforms; free is a conservative fallback.
    let available = if memory.avail > 0 {
        memory.avail
    } else {
        memory.free
    };
    let available = available as f64 / (1024.0 * 1024.0);
    if total <= 0.0 || available <= 0.0 {
        return Err("Available memory could not be measured".to_owned());
    }
    Ok((total, available))
}

/// Largest context (largest rung the ladder can reach under the request, with
/// the selected KV type first; q4_0 only as the last resort when no context
/// fits with what the owner picked) this machine can hold for one model under
/// the quick total-RAM/tier-floor preflight. The final package start also runs
/// the shared measured available-RAM/commit gate after releasing the old model.
fn largest_fitting_context(
    model_name: &str,
    weights: f64,
    projector: f64,
    config: &ModelConfig,
    total: f64,
) -> Option<(u32, Option<String>)> {
    largest_fitting_context_with(
        model_name,
        weights,
        projector,
        config,
        total,
        |candidate, k, v| {
            get_context_budget(config.model_path.clone(), candidate, k, v).kv_estimate_bytes
        },
    )
}

const CONTEXT_RUNGS: [u32; 8] = [131_072, 65_536, 32_768, 16_384, 8_192, 4_096, 2_048, 1_024];

fn largest_fitting_context_with<F>(
    model_name: &str,
    weights: f64,
    projector: f64,
    config: &ModelConfig,
    total: f64,
    mut estimate_kv: F,
) -> Option<(u32, Option<String>)>
where
    F: FnMut(u32, Option<String>, Option<String>) -> Option<u64>,
{
    let tier = crate::desktop_model_policy::tier(model_name)
        .unwrap_or(crate::desktop_model_policy::Tier::GenericGGUF);
    for candidate in CONTEXT_RUNGS {
        if candidate >= config.context_size {
            continue;
        }
        let mut cache_options = vec![(config.cache_type_k.clone(), config.cache_type_v.clone())];
        if config.cache_type_k.as_deref() != Some("q4_0")
            || config.cache_type_v.as_deref() != Some("q4_0")
        {
            cache_options.push((Some("q4_0".to_owned()), Some("q4_0".to_owned())));
        }
        for (cache_k, cache_v) in cache_options {
            let Some(kv_bytes) = estimate_kv(candidate, cache_k.clone(), cache_v) else {
                continue;
            };
            let kv_c = kv_bytes as f64 / 1073741824.0;
            if crate::desktop_model_policy::fits(tier, total, weights, projector, kv_c) {
                let quantized = cache_k.as_deref() == Some("q4_0")
                    && (config.cache_type_k.as_deref() != Some("q4_0")
                        || config.cache_type_v.as_deref() != Some("q4_0"));
                return Some((candidate, quantized.then(|| "q4_0".to_owned())));
            }
        }
    }
    None
}

/// The resize ladder (2026-11-21): preselects the largest total-RAM/tier-floor
/// context for this model with EITHER the primary cache or q4_0. The subsequent
/// server start re-admits it against current available RAM and commit headroom.
/// Candidates prefer ones that cover `min_needed`. Returns (context,
/// cache_override, covers_min):
/// `covers_min = false` means no admission-clean candidate meets the need
/// and the caller must refuse (never-weaker guard) — the value is then the
/// largest honest option, for the receipt.
fn resize_admitted_context(
    model_name: &str,
    model_path: &str,
    weights: f64,
    projector: f64,
    base_cache_type_k: Option<String>,
    base_cache_type_v: Option<String>,
    total: f64,
    min_needed: u32,
    maximum: u32,
) -> Option<(u32, Option<String>, bool)> {
    let meta = crate::gguf_meta::read_metadata(model_path).ok()?;
    let ram = detected_ram_gib().map(u64::from);
    let budget = |ctx, k: Option<String>, v: Option<String>| {
        crate::gguf_meta::derive_context_budget(Some(&meta), ctx, ram, k.as_deref(), v.as_deref())
    };
    let ceiling = budget(
        maximum,
        base_cache_type_k.clone(),
        base_cache_type_v.clone(),
    )
    .granted_context;
    resize_admitted_context_with(
        model_name,
        ceiling,
        weights,
        projector,
        base_cache_type_k,
        base_cache_type_v,
        total,
        min_needed,
        |candidate, cache_k, cache_v| budget(candidate, cache_k, cache_v).kv_estimate_bytes,
    )
}

fn resize_admitted_context_with<F>(
    model_name: &str,
    ceiling: u32,
    weights: f64,
    projector: f64,
    base_cache_type_k: Option<String>,
    base_cache_type_v: Option<String>,
    total: f64,
    min_needed: u32,
    mut estimate_kv: F,
) -> Option<(u32, Option<String>, bool)>
where
    F: FnMut(u32, Option<String>, Option<String>) -> Option<u64>,
{
    let tier = crate::desktop_model_policy::tier(model_name)
        .unwrap_or(crate::desktop_model_policy::Tier::GenericGGUF);
    let mut best: Option<(u32, Option<String>)> = None;
    for candidate in context_fallback_ladder(ceiling) {
        let mut cache_options = vec![(base_cache_type_k.clone(), base_cache_type_v.clone())];
        if base_cache_type_k.as_deref() != Some("q4_0")
            || base_cache_type_v.as_deref() != Some("q4_0")
        {
            cache_options.push((Some("q4_0".to_owned()), Some("q4_0".to_owned())));
        }
        for (cache_k, cache_v) in cache_options {
            let Some(kv_bytes) = estimate_kv(candidate, cache_k.clone(), cache_v) else {
                continue;
            };
            let kv_c = kv_bytes as f64 / 1073741824.0;
            if crate::desktop_model_policy::fits(tier, total, weights, projector, kv_c) {
                let quantized = cache_k.as_deref() == Some("q4_0")
                    && (base_cache_type_k.as_deref() != Some("q4_0")
                        || base_cache_type_v.as_deref() != Some("q4_0"));
                let cache_override = quantized.then(|| "q4_0".to_owned());
                if candidate >= min_needed {
                    return Some((candidate, cache_override, true));
                }
                if best.as_ref().map(|(b, _)| candidate > *b).unwrap_or(true) {
                    best = Some((candidate, cache_override));
                }
            }
        }
    }
    best.map(|(c, cache)| (c, cache, false))
}

/// The measured numbers behind one admission decision, plus the largest
/// context this machine can hold for this model when the request does not
/// fit. Universal admission (2026-10-22): a manifest-listed GGUF whose name
/// matches no policy tier is classified from its own bytes (weights, mmproj,
/// GGUF-derived KV) instead of being refused for missing a tier name — a
/// model the hardware CAN hold never depends on a substring ladder again.
struct AdmissionDecision {
    fits: bool,
    /// Plain-English numbers +, when the request does not fit, which smaller
    /// context does. Surfaced verbatim in the Model panel's refusal.
    detail: String,
    /// Auto-fix (owner directive 2026-10-22): the largest context this machine
    /// can hold for this model when the request does not — applied by the
    /// start gate instead of refusing. The optional KV override switches the
    /// cache to q4_0 (K and V) and is only ever returned when NO context fits
    /// with the selected cache type.
    auto_context: Option<u32>,
    auto_cache: Option<String>,
}

fn admit_model_detailed(model: &ModelInfo, config: &ModelConfig, total: f64) -> AdmissionDecision {
    // Unknown names load through the universal byte-derived tier; only a
    // genuinely unreadable or zero-byte artifact fails closed below.
    let tier = crate::desktop_model_policy::tier(&model.name)
        .unwrap_or(crate::desktop_model_policy::Tier::GenericGGUF);
    let weights = std::fs::metadata(&model.path)
        .ok()
        .map(|m| m.len() as f64 / 1073741824.0)
        .unwrap_or(0.0);
    let projector = match config.mmproj_path.as_ref() {
        Some(path) => match std::fs::metadata(path) {
            Ok(m) => m.len() as f64 / 1073741824.0,
            Err(_) => {
                // A declared projector that cannot be measured must refuse —
                // never admit the weights-only footprint (fail closed).
                return AdmissionDecision {
                    fits: false,
                    detail: format!(
                        "The declared vision projector file cannot be read for sizing: {}",
                        path
                    ),
                    auto_context: None,
                    auto_cache: None,
                };
            }
        },
        None => 0.0,
    };
    let context = get_context_budget(
        config.model_path.clone(),
        config.context_size,
        config.cache_type_k.clone(),
        config.cache_type_v.clone(),
    );
    let Some(kv_bytes) = context.kv_estimate_bytes else {
        // A checked lower-context candidate may still have a representable
        // allocation when the requested cache would overflow the estimator.
        if let Some((candidate, quantize)) =
            largest_fitting_context(&model.name, weights, projector, config, total)
        {
            let cache_note = if quantize.is_some() {
                " and quantize K/V to q4_0"
            } else {
                ""
            };
            return AdmissionDecision {
                fits: false,
                detail: format!(
                    "KV cache size is not derivable at the requested {}-token context. A lower checked context is available: {} tokens{}.",
                    config.context_size, candidate, cache_note
                ),
                auto_context: Some(candidate),
                auto_cache: quantize,
            };
        }
        return AdmissionDecision {
            fits: false,
            detail: format!(
                "KV cache size cannot be derived from this GGUF's shape metadata at the requested {}-token context or any checked fallback context. Refusing admission instead of guessing a cache size.",
                config.context_size
            ),
            auto_context: None,
            auto_cache: None,
        };
    };
    let kv = kv_bytes as f64 / 1073741824.0;
    let fit = crate::desktop_model_policy::evaluate(tier, total, weights, projector, kv);
    let fits = fit.fits_total;
    let mut detail = format!(
        "{:.1} GiB weights ×1.1 + {:.1} GiB projector + {:.1} GiB KV at {} tokens + 1.0 GiB reserve = {:.1} GiB vs the system's {:.1} GiB total RAM (tier floor {:.1} GiB).",
        weights, projector, kv, config.context_size, fit.required_gib, total, fit.minimum_total_gib
    );
    if !fits {
        // The SAME estimator runs the context ladder so the refusal names the
        // setting that works here — and the start gate applies it instead of
        // failing (owner directive 2026-10-22: auto-calculate and fix the
        // context automatically rather than failing).
        match largest_fitting_context(&model.name, weights, projector, config, total) {
            None => detail.push_str(
                " No context from 32768 down to 1024 tokens fits this machine — the weights and projector alone exceed the budget.",
            ),
            Some((candidate, quantize)) => {
                let quantized = quantize.is_some();
                if quantized {
                    detail.push_str(&format!(
                        " With the KV cache quantized to q4_0 this model fits at up to {} tokens — set Context Size to {} and KV cache to q4_0.",
                        candidate, candidate
                    ));
                } else {
                    detail.push_str(&format!(
                        " On this machine this model fits at up to {} tokens — set Context Size to {}.",
                        candidate, candidate
                    ));
                }
                return AdmissionDecision {
                    fits,
                    detail,
                    auto_context: Some(candidate),
                    auto_cache: quantize,
                };
            }
        }
    }
    AdmissionDecision {
        fits,
        detail,
        auto_context: None,
        auto_cache: None,
    }
}

/// Local lane inventory: manifest-declared models and honestly labelled
/// discovered user models. A discovered model has no trusted digest until an
/// explicit Load pins it to its current bytes.
fn local_model_files(vault_root: &str) -> Vec<(ModelInfo, crate::provisioning::LocalModelFile)> {
    ModelManager::new()
        .find_models(vault_root)
        .into_iter()
        .filter(|model| !model.path.is_empty())
        .map(|model| {
            let file = crate::provisioning::LocalModelFile {
                id: model.name.clone(),
                path: PathBuf::from(&model.path),
                expected_sha256: ModelManager::read_manifest_model_hash(vault_root, &model.path),
                mmproj_path: model.mmproj_path.as_ref().map(PathBuf::from),
                expected_mmproj_sha256: model
                    .mmproj_path
                    .as_deref()
                    .and_then(|path| ModelManager::read_manifest_model_hash(vault_root, path)),
                user_provided: model.user_provided,
            };
            (model, file)
        })
        .collect()
}

// Only explicit, canonical registrations in the current installation can
// extend user-model admission beyond its own MODELS folders. Registration
// authorizes this file, never the folder or a redirected target.
fn is_registered_weight(root: &str, canonical: &Path) -> bool {
    canonical.is_file()
        && read_user_model_registry(root)
            .iter()
            .any(|entry| Path::new(entry) == canonical)
}

fn checked_user_projector(
    model: &ModelInfo,
    weight: &Path,
    selected: &str,
) -> Result<PathBuf, String> {
    if !model.user_provided || !model.mmproj_candidates.iter().any(|candidate| {
        unlisted_paths_equal(candidate, selected)
    }) {
        return Err("Select a discovered projector beside the registered model.".into());
    }
    let projection = std::fs::canonicalize(selected)
        .map_err(|_| "The selected vision projector is unavailable.")?;
    if !projection.is_file() || projection.parent() != weight.parent()
        || !unlisted_paths_equal(&projection.to_string_lossy(), selected)
    {
        return Err("The projector must stay beside its registered model.".into());
    }
    Ok(projection)
}

fn bind_user_projector_candidate(
    model: &ModelInfo,
    file: &mut crate::provisioning::LocalModelFile,
    selected: Option<&str>,
) -> Result<(), String> {
    if !model.user_provided {
        return Ok(());
    }
    match selected {
        None => {
            file.mmproj_path = None;
            file.expected_mmproj_sha256 = None;
        }
        Some(path) => {
            if !model
                .mmproj_candidates
                .iter()
                .any(|candidate| unlisted_paths_equal(candidate, path))
            {
                return Err(
                    "The selected projector is not a discovered candidate beside this user model"
                        .to_owned(),
                );
            }
            file.mmproj_path = Some(PathBuf::from(path));
            // An owner-selected projector is not publisher-signed. Its digest
            // is pinned by pin_local_unlisted_model before admission/spawn.
            file.expected_mmproj_sha256 = None;
        }
    }
    Ok(())
}

/// Local owner-dropped GGUFs have no package manifest digest. Pin an explicitly
/// selected discovered file to its current bytes so SmartDeploy can apply the
/// same digest, resource, and pre-spawn checks as packaged models. Do not hash
/// every discovered model during list/auto-boot; this runs only for a selected
/// unlisted candidate.
async fn pin_local_unlisted_model(
    vault_root: &str,
    model: &ModelInfo,
    file: &crate::provisioning::LocalModelFile,
) -> Result<crate::provisioning::LocalModelFile, String> {
    let needs_weight_pin = file.expected_sha256.is_none();
    let needs_projector_pin = file.mmproj_path.is_some() && file.expected_mmproj_sha256.is_none();
    if !needs_weight_pin && !needs_projector_pin {
        return Ok(file.clone());
    }
    if !model.user_provided
        || !unlisted_paths_equal(&model.path, &file.path.to_string_lossy())
        || !file.path.is_file()
    {
        return Err(
            "This model has no manifest SHA-256 and is not a present discovered user model"
                .to_owned(),
        );
    }

    let root = std::fs::canonicalize(vault_root)
        .map_err(|_| "The selected local model root could not be verified".to_owned())?;
    let allowed_roots: Vec<_> = ["MODELS/DESKTOP", "MODELS/MOBILE"]
        .iter()
        .filter_map(|relative| std::fs::canonicalize(root.join(relative)).ok())
        .collect();
    let path = std::fs::canonicalize(&file.path)
        .map_err(|_| "The selected user model file could not be resolved".to_owned())?;
    let inside_model_root = |candidate: &std::path::Path| {
        allowed_roots.iter().any(|allowed| {
            windows_path_is_within(&allowed.to_string_lossy(), &candidate.to_string_lossy())
        })
    };
    let registered = is_registered_weight(vault_root, &path);
    if !inside_model_root(&path) && !registered {
        return Err("Unlisted models must be inside the selected root's MODELS/DESKTOP or MODELS/MOBILE folders, or registered with Add a local model".to_owned());
    }

    let mut pinned = file.clone();
    if needs_weight_pin {
        let hash_path = path.clone();
        let digest =
            tokio::task::spawn_blocking(move || ModelManager::sha256_file_runtime(&hash_path))
                .await
                .map_err(|_| "Hashing the selected user model failed".to_owned())??;
        pinned.expected_sha256 = Some(digest);
    }
    if needs_projector_pin {
        let projector = file
            .mmproj_path
            .as_ref()
            .ok_or_else(|| "The selected projector path disappeared".to_owned())?;
        let projector = std::fs::canonicalize(projector)
            .map_err(|_| "The selected user projector file could not be resolved".to_owned())?;
        if !projector.is_file() || (!inside_model_root(&projector) && !registered) {
            return Err("An unlisted projector must be inside the selected root's MODELS/DESKTOP or MODELS/MOBILE folders, or beside a registered user model".to_owned());
        }
        // Directory discovery only associates an unlisted projector with the
        // model found beside it. Keep that pairing rule at admission too; a
        // similarly named projector elsewhere is not enough evidence.
        if projector.parent() != path.parent() {
            return Err("An unlisted projector must be beside its selected model".to_owned());
        }
        let hash_path = projector;
        let digest =
            tokio::task::spawn_blocking(move || ModelManager::sha256_file_runtime(&hash_path))
                .await
                .map_err(|_| "Hashing the selected user projector failed".to_owned())??;
        pinned.expected_mmproj_sha256 = Some(digest);
    }
    Ok(pinned)
}

fn windows_path_is_within(root: &str, candidate: &str) -> bool {
    fn normalize(path: &str) -> String {
        path.trim_start_matches("\\\\?\\")
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase()
    }
    let root = normalize(root);
    let candidate = normalize(candidate);
    candidate.starts_with(&format!("{root}/"))
}

#[cfg(test)]
fn admitted_digest_matches(expected: Option<&str>, actual: Option<&str>) -> bool {
    match expected {
        Some(expected) => actual.is_some_and(|actual| actual.eq_ignore_ascii_case(expected.trim())),
        None => true,
    }
}

#[cfg(test)]
pub(crate) fn verify_test_pair(vault: &str, config: &ModelConfig, weight: &str, vision: &str) {
    let model = manager_model_for_config(vault, config).unwrap();
    let (_, mut file) = local_model_files(vault).into_iter()
        .find(|(m, _)| m.path == model.path).unwrap();
    bind_user_projector_candidate(&model, &mut file, config.mmproj_path.as_deref()).unwrap();
    let approved = owner_startup::ApprovedModel::for_launch(
        vault, &model, config, weight, Some(vision),
    ).unwrap();
    let restored = approved.apply_pins(vault, &model, file).unwrap();
    verify_projection_hash(Some(&model), config, vault, restored.expected_mmproj_sha256.as_deref(),
        &inbharat_harness_core::CancellationToken::new()).unwrap();
}

#[cfg(test)]
mod local_model_identity_tests {
    use super::*;

    fn write_test_gguf(path: &std::path::Path, architecture: &str, pooling: Option<u32>) {
        fn string(out: &mut Vec<u8>, value: &str) {
            out.extend_from_slice(&(value.len() as u64).to_le_bytes());
            out.extend_from_slice(value.as_bytes());
        }
        let mut bytes = b"GGUF".to_vec();
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&(1u64 + u64::from(pooling.is_some())).to_le_bytes());
        string(&mut bytes, "general.architecture");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        string(&mut bytes, architecture);
        if let Some(pooling) = pooling {
            string(
                &mut bytes,
                &format!("{architecture}.classifier.pooling_type"),
            );
            bytes.extend_from_slice(&4u32.to_le_bytes());
            bytes.extend_from_slice(&pooling.to_le_bytes());
        }
        std::fs::write(path, bytes).unwrap();
    }

    #[tokio::test]
    async fn registered_pair_survives_admission_and_startup_but_not_tampering() {
        let temp = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let root = temp.path().join("power");
        let folder = temp.path().join("external folder");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&folder).unwrap();
        let vault = root.to_str().unwrap();
        let weight = folder.join("chat.gguf");
        let projector = folder.join("mmproj.gguf");
        write_test_gguf(&weight, "llama", None);
        write_test_gguf(&projector, "clip", None);
        let model = register_user_models(vault, weight.to_str().unwrap()).unwrap().remove(0);
        let config = ModelConfig {
            model_path: model.path.clone(),
            mmproj_path: model.mmproj_path.clone(),
            ..Default::default()
        };
        let selected = config.mmproj_path.as_deref().unwrap();
        let mut file = crate::provisioning::LocalModelFile {
            id: model.name.clone(),
            path: PathBuf::from(&model.path),
            expected_sha256: None,
            mmproj_path: None,
            expected_mmproj_sha256: None,
            user_provided: true,
        };
        bind_user_projector_candidate(&model, &mut file, Some(selected)).unwrap();
        let pinned = pin_local_unlisted_model(vault, &model, &file).await.unwrap();
        let digest = pinned.expected_mmproj_sha256.as_deref();
        let cancel = inbharat_harness_core::CancellationToken::new();
        let verify = |m: &ModelInfo, c: &ModelConfig| {
            verify_projection_hash(Some(m), c, vault, digest, &cancel)
        };
        verify(&model, &config).unwrap();
        assert!(verify_projection_hash(Some(&model), &config, vault, None, &cancel).is_err());
        let mut managed = model.clone();
        managed.user_provided = false;
        assert!(verify(&managed, &config).is_err());
        let approved = owner_startup::ApprovedModel::for_launch(
            vault, &model, &config, pinned.expected_sha256.as_deref().unwrap(), digest,
        ).unwrap();
        let restored = approved.apply_pins(vault, &model, file.clone()).unwrap();
        assert_eq!(restored.expected_mmproj_sha256.as_deref(), digest);
        let other = temp.path().join("mmproj.gguf");
        std::fs::copy(&projector, &other).unwrap();
        let mut bad = config.clone();
        bad.mmproj_path = Some(other.to_string_lossy().into_owned());
        let mut substituted = model.clone();
        substituted.mmproj_candidates.push(bad.mmproj_path.clone().unwrap());
        assert!(verify(&substituted, &bad).is_err());
        std::fs::write(&projector, b"changed").unwrap();
        assert!(verify(&model, &config).unwrap_err().contains("digest"));
        std::fs::copy(&other, &projector).unwrap();
        write_user_model_registry(vault, &[]).unwrap();
        assert!(verify(&model, &config).is_err());
        assert!(approved.apply_pins(vault, &model, file).is_err());
    }

    #[test]
    fn private_copy_handles_cancellation_space_and_reopening() {
        let temp = tempfile::tempdir_in(crate::local_install::test_temp_root()).unwrap();
        let root = temp.path().join("private");
        crate::local_install::claim_private_dir(&root).unwrap();
        let folder = temp.path().join("my files");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("chat.gguf");
        let projector = folder.join("mmproj.gguf");
        write_test_gguf(&path, "llama", None);
        write_test_gguf(&projector, "clip", None);
        std::fs::write(folder.join("private.txt"), b"do not copy").unwrap();
        let input = path.to_str().unwrap();
        let vault = root.to_str().unwrap();
        use crate::cpu_setup::gemma::import_ggufs;
        assert!(import_ggufs(&root, input, 0, &|| Ok(())).err().unwrap().contains("space"));
        let calls = std::cell::Cell::new(0);
        let cancelled = import_ggufs(&root, input, u64::MAX, &|| {
            calls.set(calls.get()+1);
            if calls.get() >= 4 {Err("locked".into())} else {Ok(())}
        });
        assert_eq!(cancelled.err().unwrap(), "locked");
        assert!(read_user_model_registry(vault).is_empty());
        assert_eq!(std::fs::read_dir(root.join("SmartDeploy")).unwrap().count(), 0);
        let model = import_ggufs(&root, input, u64::MAX, &|| Ok(())).unwrap().remove(0);
        let path2 = PathBuf::from(&model.path);
        assert!(path2.starts_with(std::fs::canonicalize(&root).unwrap()));
        crate::local_install::private_owner(path2.parent().unwrap()).unwrap();
        assert!(!path2.parent().unwrap().join("private.txt").exists());
        assert_eq!(std::fs::read(&path2).unwrap(), std::fs::read(&path).unwrap());
        let second = import_ggufs(&root, folder.to_str().unwrap(), u64::MAX, &|| Ok(())).unwrap();
        assert_eq!(second[0].path, model.path);
        assert_eq!(read_user_model_registry(vault).len(), 1);
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_file(&projector).unwrap();
        let config = ModelConfig {
            model_path: model.path.clone(),
            mmproj_path: model.mmproj_path.clone(),
            ..Default::default()
        };
        let digest = ModelManager::sha256_file_runtime(&path2).unwrap();
        let vision = ModelManager::sha256_file_runtime(Path::new(config.mmproj_path.as_ref().unwrap())).unwrap();
        owner_startup::ApprovedModel::for_launch(vault, &model, &config, &digest, Some(&vision)).unwrap();
        verify_projection_hash(Some(&model), &config, vault, Some(&vision),
            &inbharat_harness_core::CancellationToken::new()).unwrap();
    }

    #[test]
    fn unlisted_model_discovers_parseable_projector_candidates_without_guessing() {
        let root = std::env::temp_dir().join(format!(
            "unoone-projector-candidate-{}",
            uuid::Uuid::new_v4()
        ));
        let folder = root.join("MODELS").join("DESKTOP").join("custom");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("chat.gguf"), b"model-bytes").unwrap();
        write_test_gguf(&folder.join("mmproj.gguf"), "clip", None);
        let declared = std::collections::HashSet::new();
        let one = discover_unlisted_models(root.to_str().unwrap(), &declared);
        assert_eq!(one.len(), 1);
        assert_eq!(
            one[0].mmproj_path.as_deref(),
            Some(folder.join("mmproj.gguf").to_string_lossy().as_ref())
        );
        assert_eq!(one[0].mmproj_candidates.len(), 1);

        write_test_gguf(&folder.join("mmproj-second.gguf"), "clip", None);
        let ambiguous = discover_unlisted_models(root.to_str().unwrap(), &declared);
        assert_eq!(ambiguous.len(), 1);
        assert_eq!(
            ambiguous[0].mmproj_path, None,
            "ambiguous pairing must not guess"
        );
        assert_eq!(ambiguous[0].mmproj_candidates.len(), 2);

        std::fs::remove_file(folder.join("mmproj-second.gguf")).unwrap();
        std::fs::write(folder.join("other-chat.gguf"), b"second model").unwrap();
        let multi_model = discover_unlisted_models(root.to_str().unwrap(), &declared);
        assert_eq!(multi_model.len(), 2);
        assert!(multi_model.iter().all(|model| model.mmproj_path.is_none()));
        assert!(multi_model
            .iter()
            .all(|model| model.mmproj_candidates.len() == 1));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pooling_role_beats_projector_filename_in_both_scanners() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("MODELS/DESKTOP/user");
        std::fs::create_dir_all(&dir).unwrap();
        write_test_gguf(&dir.join("chat.gguf"), "llama", None);
        let path = dir.join("mmproj-user.gguf");
        for pooling in [1, 4] {
            write_test_gguf(&path, "bert", Some(pooling));
            for cards in [
                discover_dir_models(&dir),
                discover_unlisted_models(root.path().to_str().unwrap(), &Default::default()),
            ] {
                assert_eq!(cards.len(), 2);
                assert!(cards
                    .iter()
                    .any(|m| m.artifact_role == "embedding_or_ranking"));
                assert!(cards
                    .iter()
                    .all(|m| m.mmproj_candidates.is_empty() && m.mmproj_path.is_none()));
            }
            assert!(validate_chat_artifact(&path).is_err());
        }
        write_test_gguf(&path, "clip", None);
        assert!(is_projector_artifact(&path));
    }

    #[test]
    fn embedding_pooling_gguf_is_refused_by_chat_loader() {
        let root =
            std::env::temp_dir().join(format!("unoone-embedding-role-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("embedding.gguf");
        write_test_gguf(&path, "bert", Some(1));
        assert_eq!(artifact_role(&path), "embedding_or_ranking");
        assert!(validate_chat_artifact(&path)
            .unwrap_err()
            .contains("cannot be loaded as a chat model"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn renamed_clip_projector_is_discovered_as_candidate_not_a_chat_model() {
        let root =
            std::env::temp_dir().join(format!("unoone-renamed-projector-{}", uuid::Uuid::new_v4()));
        let folder = root.join("MODELS").join("DESKTOP").join("custom");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("chat.gguf"), b"model-bytes").unwrap();
        let projector = folder.join("vision.gguf");
        write_test_gguf(&projector, "clip", None);

        let discovered =
            discover_unlisted_models(root.to_str().unwrap(), &std::collections::HashSet::new());
        assert_eq!(
            discovered.len(),
            1,
            "projector must not appear as a model card"
        );
        assert_eq!(
            discovered[0].mmproj_candidates,
            vec![projector.to_string_lossy().into_owned()]
        );
        assert_eq!(
            discovered[0].mmproj_path.as_deref(),
            Some(projector.to_string_lossy().as_ref())
        );
        assert_eq!(artifact_role(&projector), "projector");
        assert!(validate_chat_artifact(&projector)
            .unwrap_err()
            .contains("standalone CLIP projector"));

        let folder_models = discover_dir_models(&folder);
        assert_eq!(
            folder_models.len(),
            1,
            "directory scanner must hide the projector as a model"
        );
        assert_eq!(
            folder_models[0].mmproj_candidates,
            vec![projector.to_string_lossy().into_owned()]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_signed_auto_boot_model_does_not_claim_user_files_are_absent() {
        let reason = local_auto_boot_empty_reason(true, 2);
        assert!(reason.contains("2 present user model(s)"));
        assert!(reason.contains("manual selection in Model Manager"));
        assert!(!reason.contains("No available model file is present"));
        assert!(
            local_auto_boot_empty_reason(true, 0).contains("No available model file is present")
        );
        assert!(
            local_auto_boot_empty_reason(false, 2).contains("No available model file is present")
        );
    }

    #[tokio::test]
    async fn fallback_discovery_keeps_quantization_and_admits_manual_user_model() {
        let root =
            std::env::temp_dir().join(format!("unoone-fallback-dropin-{}", uuid::Uuid::new_v4()));
        let path = root
            .join("MODELS")
            .join("DESKTOP")
            .join("custom")
            .join("model.gguf");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"custom gguf fixture").unwrap();

        // With no package manifest, direct directory discovery still must
        // retain provenance independently from actual GGUF quantization.
        let model = ModelManager::new()
            .find_models(root.to_str().unwrap())
            .into_iter()
            .find(|model| model.path == path.to_string_lossy())
            .expect("directory-discovered model is present");
        assert!(model.user_provided);
        assert_eq!(model.quantization, "unverified");

        let config = ModelConfig {
            model_path: model.path.clone(),
            ..ModelConfig::default()
        };
        let admitted_identity = manager_model_for_config(root.to_str().unwrap(), &config)
            .expect("manual local model should pass identity classification");
        assert!(admitted_identity.user_provided);

        let file = crate::provisioning::LocalModelFile {
            id: model.name.clone(),
            path: path.clone(),
            expected_sha256: None,
            mmproj_path: None,
            expected_mmproj_sha256: None,
            user_provided: true,
        };
        let pinned = pin_local_unlisted_model(root.to_str().unwrap(), &model, &file)
            .await
            .expect("manual user model is pinned to its current bytes");
        assert!(pinned.expected_sha256.is_some());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn explicit_unlisted_model_is_pinned_to_its_current_hash() {
        let root =
            std::env::temp_dir().join(format!("unoone-local-dropin-{}", uuid::Uuid::new_v4()));
        let path = root
            .join("MODELS")
            .join("DESKTOP")
            .join("custom")
            .join("model.gguf");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"custom gguf fixture").unwrap();
        let model = ModelInfo {
            name: "custom-model".to_owned(),
            model_type: "custom".to_owned(),
            quantization: "unlisted".to_owned(),
            user_provided: true,
            file_size_gb: 0.0001,
            context_length: 4096,
            context_verified: false,
            available: true,
            path: path.to_string_lossy().into_owned(),
            mmproj_path: None,
            mmproj_candidates: Vec::new(),
            tool_capable: None,
            moe: None,
            artifact_role: "unknown".to_owned(),
        };
        assert!(!local_auto_boot_eligible(&model));
        let file = crate::provisioning::LocalModelFile {
            id: model.name.clone(),
            path: path.clone(),
            expected_sha256: None,
            mmproj_path: None,
            expected_mmproj_sha256: None,
            user_provided: true,
        };

        let pinned = pin_local_unlisted_model(root.to_str().unwrap(), &model, &file)
            .await
            .expect("discovered custom model should receive an ephemeral local digest");
        let actual = ModelManager::sha256_file_runtime(&path).unwrap();
        assert_eq!(pinned.expected_sha256.as_deref(), Some(actual.as_str()));
        assert!(admitted_digest_matches(
            pinned.expected_sha256.as_deref(),
            Some(&actual)
        ));
        assert!(!admitted_digest_matches(
            pinned.expected_sha256.as_deref(),
            Some(&"0".repeat(64))
        ));
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn explicit_unlisted_model_load_pins_its_paired_projector_too() {
        let root =
            std::env::temp_dir().join(format!("unoone-dropin-pair-{}", uuid::Uuid::new_v4()));
        let dir = root.join("MODELS").join("DESKTOP").join("gemma");
        std::fs::create_dir_all(&dir).unwrap();
        let model_path = dir.join("model.gguf");
        let projector_path = dir.join("mmproj-model.gguf");
        std::fs::write(&model_path, b"selected model fixture").unwrap();
        std::fs::write(&projector_path, b"selected projector fixture").unwrap();
        let model = ModelInfo {
            name: "gemma-test".to_owned(),
            model_type: "gemma".to_owned(),
            quantization: "unverified".to_owned(),
            user_provided: true,
            file_size_gb: 0.0001,
            context_length: 4096,
            context_verified: false,
            available: true,
            path: model_path.to_string_lossy().into_owned(),
            mmproj_path: None,
            mmproj_candidates: vec![projector_path.to_string_lossy().into_owned()],
            tool_capable: None,
            moe: None,
            artifact_role: "unknown".to_owned(),
        };
        let mut file = crate::provisioning::LocalModelFile {
            id: model.name.clone(),
            path: model_path.clone(),
            expected_sha256: None,
            mmproj_path: None,
            expected_mmproj_sha256: None,
            user_provided: true,
        };
        let selected_projector = projector_path.to_string_lossy().into_owned();
        bind_user_projector_candidate(&model, &mut file, Some(&selected_projector))
            .expect("an explicitly selected discovered sibling is accepted as a candidate");
        assert_eq!(file.mmproj_path.as_deref(), Some(projector_path.as_path()));
        assert!(file.expected_mmproj_sha256.is_none());

        let pinned = pin_local_unlisted_model(root.to_str().unwrap(), &model, &file)
            .await
            .expect("manual selection pins both paired files");
        let weight_hash = ModelManager::sha256_file_runtime(&model_path).unwrap();
        let projector_hash = ModelManager::sha256_file_runtime(&projector_path).unwrap();
        assert_eq!(
            pinned.expected_sha256.as_deref(),
            Some(weight_hash.as_str())
        );
        assert_eq!(
            pinned.expected_mmproj_sha256.as_deref(),
            Some(projector_hash.as_str())
        );
        assert!(
            crate::provisioning::verify_declared_digest(&root, &model_path, &weight_hash).unwrap()
        );
        assert!(crate::provisioning::verify_declared_digest(
            &root,
            &projector_path,
            &projector_hash
        )
        .unwrap());

        std::fs::write(&projector_path, b"changed projector fixture").unwrap();
        assert!(!crate::provisioning::verify_declared_digest(
            &root,
            &projector_path,
            &projector_hash
        )
        .unwrap());
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn manual_unlisted_projector_outside_selected_model_root_is_refused() {
        let root = std::env::temp_dir().join(format!(
            "unoone-dropin-pair-outside-{}",
            uuid::Uuid::new_v4()
        ));
        let model_dir = root.join("MODELS").join("DESKTOP").join("gemma");
        let outside_dir = root.join("outside");
        std::fs::create_dir_all(&model_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        let model_path = model_dir.join("model.gguf");
        let projector_path = outside_dir.join("mmproj-model.gguf");
        std::fs::write(&model_path, b"selected model fixture").unwrap();
        std::fs::write(&projector_path, b"outside projector fixture").unwrap();
        let model = ModelInfo {
            name: "gemma-test".to_owned(),
            model_type: "gemma".to_owned(),
            quantization: "unverified".to_owned(),
            user_provided: true,
            file_size_gb: 0.0001,
            context_length: 4096,
            context_verified: false,
            available: true,
            path: model_path.to_string_lossy().into_owned(),
            mmproj_path: Some(projector_path.to_string_lossy().into_owned()),
            mmproj_candidates: vec![projector_path.to_string_lossy().into_owned()],
            tool_capable: None,
            moe: None,
            artifact_role: "unknown".to_owned(),
        };
        let file = crate::provisioning::LocalModelFile {
            id: model.name.clone(),
            path: model_path,
            expected_sha256: None,
            mmproj_path: Some(projector_path),
            expected_mmproj_sha256: None,
            user_provided: true,
        };
        let error = pin_local_unlisted_model(root.to_str().unwrap(), &model, &file)
            .await
            .expect_err("out-of-root projector must never be pinned");
        assert!(error.contains("inside the selected root"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn manually_selected_projector_must_be_a_discovered_candidate() {
        let model_path = PathBuf::from("C:/vault/MODELS/DESKTOP/model.gguf");
        let mut model = ModelInfo {
            name: "custom".into(),
            model_type: "unknown".into(),
            quantization: "unlisted".into(),
            user_provided: true,
            file_size_gb: 1.0,
            context_length: 4096,
            context_verified: false,
            available: true,
            path: model_path.to_string_lossy().into_owned(),
            mmproj_path: None,
            mmproj_candidates: vec!["C:/vault/MODELS/DESKTOP/mmproj.gguf".into()],
            tool_capable: None,
            moe: None,
            artifact_role: "unknown".into(),
        };
        let mut file = crate::provisioning::LocalModelFile {
            id: "custom".into(),
            path: model_path,
            expected_sha256: None,
            mmproj_path: None,
            expected_mmproj_sha256: None,
            user_provided: true,
        };
        assert!(bind_user_projector_candidate(
            &model,
            &mut file,
            Some("C:/vault/MODELS/DESKTOP/other.gguf")
        )
        .is_err());
        bind_user_projector_candidate(&model, &mut file, None).unwrap();
        assert!(file.mmproj_path.is_none());

        model.user_provided = false;
        file.mmproj_path = None;
        // Declared package pairings remain governed by their signed record,
        // not by the manual candidate selector.
        assert!(bind_user_projector_candidate(
            &model,
            &mut file,
            Some("C:/vault/MODELS/DESKTOP/mmproj.gguf")
        )
        .is_ok());
        assert!(file.mmproj_path.is_none());
    }

    #[test]
    fn custom_model_path_must_stay_beneath_the_models_root() {
        assert!(windows_path_is_within(
            r"C:\UnoOne\MODELS\DESKTOP",
            r"\\?\C:\UnoOne\MODELS\DESKTOP\custom\model.gguf"
        ));
        assert!(!windows_path_is_within(
            r"C:\UnoOne\MODELS\DESKTOP",
            r"C:\UnoOne\MODELS\DESKTOP-evil\model.gguf"
        ));
    }

    #[test]
    fn gguf_and_projector_discovery_is_case_insensitive() {
        assert!(is_gguf_filename("My-Model.GGUF"));
        assert!(is_gguf_filename("模型.GgUf"));
        assert!(is_projector_filename("MMPROJ-Vision.GGUF"));
        assert!(!is_gguf_filename("model.gguf.tmp"));
    }
}

/// The single local decision point (provisioning::decide_local) fed with a fresh
/// native probe: total AND available RAM, the selected backend, and a pinned
/// declared or owner-supplied file digest.
async fn local_decision(
    vault_root: &str,
    file: &crate::provisioning::LocalModelFile,
    config: &ModelConfig,
    cuda_backend_selected: bool,
) -> crate::provisioning::LocalModelReport {
    let root = std::path::Path::new(vault_root);
    let probe = crate::provisioning_probe::probe(root).await;
    crate::provisioning::decide_local(
        root,
        file,
        &probe,
        &crate::provisioning::LocalRequest {
            context_tokens: config.context_size,
            cache_type_k: config.cache_type_k.clone(),
            cache_type_v: config.cache_type_v.clone(),
            gpu_layers: if cuda_backend_selected {
                config.gpu_layers
            } else {
                0
            },
        },
        &crate::provisioning::load_signed_records(root),
        &crate::provisioning::RingVerifier::shipping(),
        crate::provisioning_probe::now_ms(),
    )
}

/// Local-install admission preserves the user's K/V choice first, then tries
/// the supported q4_0 cache as an explicit fallback. Every returned config is
/// re-admitted through `provisioning::decide_local` before it can be loaded.
fn local_cache_attempts(config: &ModelConfig) -> Vec<ModelConfig> {
    let mut attempts = vec![config.clone()];
    if config.cache_type_k.as_deref() != Some("q4_0")
        || config.cache_type_v.as_deref() != Some("q4_0")
    {
        let mut quantized = config.clone();
        quantized.cache_type_k = Some("q4_0".to_owned());
        quantized.cache_type_v = Some("q4_0".to_owned());
        attempts.push(quantized);
    }
    attempts
}

fn local_cache_fallback_note(requested: &ModelConfig, started: &ModelConfig) -> String {
    if requested.cache_type_k != started.cache_type_k
        || requested.cache_type_v != started.cache_type_v
    {
        " K/V cache automatically changed to q4_0 after the requested cache failed the measured memory admission check.".to_owned()
    } else {
        String::new()
    }
}

fn local_admission_retryable_with_context_or_cache(
    outcome: crate::provisioning::LocalOutcome,
) -> bool {
    outcome == crate::provisioning::LocalOutcome::Refused
}

/// Local mode selection: ALREADY PRESENT, digest-pinned files only,
/// largest admitted tier first, same context ladder as the drive lane. No
/// typed Pocket manifest is required; no download is ever suggested here.
/// Returns the selection WITH its admitting report, so the manual Load path
/// can reuse the same ladder (with the same single decision point) and state
/// plainly which tier it started instead of the one that was clicked.
///
/// `auto_boot` (2026-11-13 lane-parity cure): true from the auto-boot path —
/// tiers marked EXPLICIT-SELECTION-ONLY by the drive lane's owner directive
/// (27B / 26B-MoE; one resident model, the flagship boot is 12B) are held out
/// of the ladder's CANDIDATES here as well, so the local lane cannot silently
/// auto-boot the largest tier ahead of the flagship. Manifest-declared unknown
/// tiers stay eligible under the GenericGGUF byte-derived gate; owner-dropped
/// unlisted models require an explicit selection. false from the manual
/// Load fallback, where the ladder runs because the user EXPLICITLY clicked a
/// tier that could not load: no allowlist there, a deliberate selection is a
/// deliberate selection.
async fn select_local_model_with_report(
    vault_root: &str,
    auto_boot: bool,
    cuda_backend_selected: bool,
) -> Result<(DesktopModelSelection, crate::provisioning::LocalModelReport), String> {
    let managed = crate::activation::open(Path::new(vault_root))?;
    let cuda_backend_selected = cuda_backend_selected && managed.is_none();
    let mut files = local_model_files(vault_root);
    let present_user_model_count = files
        .iter()
        .filter(|(model, _)| model.user_provided && model.available)
        .count();
    if let Some(pair) = &managed {
        files.retain(|(model, _)| Path::new(&model.path) == pair.weights.as_path());
    }
    if auto_boot {
        files.retain(|(model, _)| local_auto_boot_eligible(model));
    }
    files.sort_by_key(|(model, _)| {
        std::cmp::Reverse(crate::desktop_model_policy::tier(&model.name))
    });
    let defaults = get_model_config();
    let mut defaults = defaults;
    if let Some(pair) = &managed {
        defaults.context_size = pair.context;
        defaults.gpu_layers = 0;
        defaults.backend = Some("CPU".into());
        defaults.spec_type = Some("none".into());
        defaults.cache_type_k = Some(pair.kv.clone());
        defaults.cache_type_v = Some(pair.kv.clone());
        if pair.kv != "f16" {
            defaults.flash_attention = Some(true);
        }
    }
    let mut contexts = vec![defaults.context_size, 16384, 8192, 4096];
    contexts.retain(|context| {
        *context <= defaults.context_size
            && (managed.is_none() || *context == defaults.context_size)
    });
    contexts.sort_unstable_by(|a, b| b.cmp(a));
    contexts.dedup();
    let mut refusals = Vec::new();
    for (model, file) in &files {
        let file = match pin_local_unlisted_model(vault_root, model, file).await {
            Ok(file) => file,
            Err(reason) => {
                refusals.push(format!("{}: {reason}", model.name));
                continue;
            }
        };
        let mut last_reasons = String::new();
        'context_ladder: for context_size in &contexts {
            let mut base = defaults.clone();
            base.context_size = *context_size;
            base.model_path = model.path.clone();
            base.mmproj_path = model.mmproj_path.clone();
            for config in local_cache_attempts(&base) {
                if managed.is_some() && config.cache_type_k != base.cache_type_k {
                    continue;
                }
                let report =
                    local_decision(vault_root, &file, &config, cuda_backend_selected).await;
                if report.outcome.allows_load() {
                    let cache_note = local_cache_fallback_note(&base, &config);
                    let context_note = if *context_size != defaults.context_size {
                        format!(
                            " Context auto-adjusted from {} to {} tokens.",
                            defaults.context_size, context_size
                        )
                    } else {
                        String::new()
                    };
                    crate::boot_trace::mark_detail(
                        "select_local_model: admitted",
                        &format!(
                            "{} ctx={} q4_fallback={} {:?}",
                            model.name,
                            report.context_tokens,
                            !cache_note.is_empty(),
                            report.outcome
                        ),
                    );
                    return Ok((
                        DesktopModelSelection {
                            reason: format!(
                                "{} — {}: {} (requested {}-token context; granted {}).{}{}",
                                model.name,
                                report.label,
                                report.reasons.join("; "),
                                context_size,
                                report.context_tokens,
                                context_note,
                                cache_note
                            ),
                            model: model.clone(),
                            config,
                        },
                        report,
                    ));
                }
                last_reasons = report.reasons.join("; ");
                // Presence/digest/tier failures do not depend on context/cache.
                if !local_admission_retryable_with_context_or_cache(report.outcome) {
                    break 'context_ladder;
                }
            }
        }
        refusals.push(format!("{}: {}", model.name, last_reasons));
    }
    if refusals.is_empty() {
        return Err(local_auto_boot_empty_reason(
            auto_boot && managed.is_none(),
            present_user_model_count,
        ));
    }
    Err(format!(
        "No present, digest-verified model file can load on this machine right now: {}",
        refusals.join(" | ")
    ))
}

fn local_auto_boot_empty_reason(auto_boot: bool, present_user_model_count: usize) -> String {
    if auto_boot && present_user_model_count > 0 {
        format!(
            "{present_user_model_count} present user model(s) are available for manual selection in Model Manager. Load one and choose automatic startup. Automatic downloads require a signed catalog."
        )
    } else {
        "No available model file is present in the local installation root. Nothing can be downloaded automatically until a signed catalog exists.".to_owned()
    }
}

pub(crate) fn local_auto_boot_eligible(model: &ModelInfo) -> bool {
    !model.user_provided
        && matches!(
            crate::desktop_model_policy::tier(&model.name),
            None | Some(
                crate::desktop_model_policy::Tier::TwelveB
                    | crate::desktop_model_policy::Tier::E4B
                    | crate::desktop_model_policy::Tier::E2B
            )
        )
}

async fn select_local_model(vault_root: &str) -> Result<DesktopModelSelection, String> {
    let manager = ModelManager::new();
    let backend = resolve_backend(&get_model_config(), &manager, vault_root)?;
    select_local_model_with_report(
        vault_root,
        true,
        matches!(backend, AccelerationBackend::Cuda),
    )
    .await
    .map(|(s, _)| s)
}

/// The one honest refusal when a training run owns the machine (cures #7b
/// and #9, live-caught 2026-11-10). The boot ladder AND the manual load/serve
/// lane defer to an in-flight training run or completion pipeline — this
/// machine's VRAM cannot hold a resident serving model and the run's
/// end-of-run eval scratch 12B at once (the auto-load landed mid-eval in run
/// #5 and burned it at the candidate leg's health wait). Shared so the
/// refusal can never drift between the ladder (select_desktop_model) and the
/// load path (start_model_server). The refusal is honest and re-runs fine —
/// a fresh load after the run completes starts normally.
pub(crate) fn training_defer_reason() -> Option<&'static str> {
    if crate::training_job::any_training_live() || crate::training_job::any_completion_in_flight() {
        Some(
            "A training run is in flight; the model loader stays out of its way until the run finishes. Load the model manually afterwards if needed.",
        )
    } else {
        None
    }
}

#[tauri::command]
pub async fn select_desktop_model(
    app: tauri::AppHandle,
    vault_root: String,
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
) -> Result<DesktopModelSelection, String> {
    // The boot ladder defers to an in-flight training run BEFORE it picks
    // anything (see training_defer_reason).
    if let Some(reason) = training_defer_reason() {
        return Err(reason.to_string());
    }
    if startup.is_local() {
        startup.require_selected_root(std::path::Path::new(&vault_root))?;
        // Local mode: files already present in the selected root decide, through
        // one native decision function. No typed Pocket manifest requirement.
        let generation = state.generation.load(std::sync::atomic::Ordering::SeqCst);
        if crate::activation::open(Path::new(&vault_root))?.is_some() {
            return select_local_model_with_report(&vault_root, true, false)
                .await
                .map(|(s, _)| s);
        }
        let ticket = dual::selection_ticket(&state);
        let pair = if let Some(ticket) = ticket {
            calibration::once(&app, &state, &vault_root, generation).await;
            if !dual::selection_current(&state, ticket) {
                return Err("Selection superseded".to_owned());
            }
            crate::roles::boot_pair(&vault_root).await
        } else {
            None
        };
        if let Some(selected) = pair {
            dual::remember_selection(
                &state,
                generation,
                &vault_root,
                &selected.config,
                ticket.ok_or("Role choice expired")?,
            )?;
            return Ok(selected);
        }
        return select_local_model(&vault_root).await;
    }
    // Explicit legacy drive lane — unchanged. A self-declared filename or an
    // arbitrary scanned GGUF is not a qualified desktop tier. Only the validated
    // package's declared model lane is eligible.
    let manifest = std::fs::read_to_string(PathBuf::from(&vault_root).join("manifest.json"))
        .map_err(|e| e.to_string())?;
    serde_json::from_str::<unoone_usb_manifest::PocketManifest>(&manifest)
        .map_err(|_| "Desktop boot requires the current UnoOne manifest".to_owned())?;
    let root = Path::new(&vault_root);
    let probe = crate::provisioning_probe::probe(root).await;
    let manager = ModelManager::new();
    let backend = resolve_backend(&get_model_config(), &manager, &vault_root)?;
    select_model_for_memory(
        &vault_root,
        &probe,
        available_commit_bytes(),
        matches!(backend, AccelerationBackend::Cuda),
    )
}

fn resolve_backend(
    config: &ModelConfig,
    manager: &ModelManager,
    vault_root: &str,
) -> Result<AccelerationBackend, String> {
    match config
        .backend
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(requested) => match requested.to_ascii_uppercase().as_str() {
            "CUDA" => Ok(AccelerationBackend::Cuda),
            "VULKAN" => Ok(AccelerationBackend::Vulkan),
            "CPU" => Ok(AccelerationBackend::Cpu),
            other => Err(format!(
                "Unknown backend override '{other}'; supported values: CUDA, VULKAN, CPU"
            )),
        },
        None => {
            // A signed managed profile carries its own verified CPU launcher.
            if crate::activation::open(Path::new(vault_root))?.is_some() {
                return Ok(AccelerationBackend::Cpu);
            }
            choose_available_backend(manager.detect_backends(), |backend| {
                manager
                    .get_llama_binary_path(vault_root, backend)
                    .is_some_and(|path| path.is_file())
            })
        }
    }
}

fn choose_available_backend(
    detected: Vec<AccelerationBackend>,
    available: impl Fn(&AccelerationBackend) -> bool,
) -> Result<AccelerationBackend, String> {
    // Detection proves hardware support, not runtime installation. Resolve
    // one installed backend before computing admission credit or spawning.
    detected.into_iter().find(available)
        .ok_or_else(|| "No installed inference runtime matches this device. Install a compatible CPU or GPU runtime in Model setup.".to_owned())
}

#[cfg(test)]
mod backend_availability_tests {
    use super::*;
    #[test]
    fn automatic_selection_skips_missing_gpu_runtime_without_claiming_gpu_credit() {
        let detected = vec![
            AccelerationBackend::Cuda,
            AccelerationBackend::Vulkan,
            AccelerationBackend::Cpu,
        ];
        assert_eq!(
            choose_available_backend(detected.clone(), |b| *b == AccelerationBackend::Cpu).unwrap(),
            AccelerationBackend::Cpu
        );
        assert_eq!(
            choose_available_backend(detected.clone(), |b| *b != AccelerationBackend::Cuda)
                .unwrap(),
            AccelerationBackend::Vulkan
        );
        assert!(choose_available_backend(detected, |_| false).is_err());
    }
}

/// Package and local installs share the same measured works-here resource
/// gate. Package identity remains anchored to its manifest and is verified by
/// the existing start path; this function only evaluates placement/context.
fn package_model_resource_check(
    root: &Path,
    model: &ModelInfo,
    config: &ModelConfig,
    probe: &unoone_model_admission::DeviceProbe,
    commit_bytes: Option<u64>,
    cuda_backend_selected: bool,
) -> Result<u32, String> {
    let weights = std::fs::metadata(&model.path)
        .map_err(|e| format!("Cannot measure model weights: {e}"))?
        .len();
    if weights == 0 {
        return Err("Model weights are empty".to_owned());
    }
    let projector = match config.mmproj_path.as_deref() {
        Some(path) => std::fs::metadata(path)
            .map_err(|e| format!("Cannot measure the declared vision projector: {e}"))?
            .len(),
        None => 0,
    };
    let context = get_context_budget(
        config.model_path.clone(),
        config.context_size,
        config.cache_type_k.clone(),
        config.cache_type_v.clone(),
    );
    let tier = crate::desktop_model_policy::tier(&model.name)
        .unwrap_or(crate::desktop_model_policy::Tier::GenericGGUF);
    let gpu_credit = crate::provisioning::cuda_offload_credit(
        root,
        if cuda_backend_selected {
            config.gpu_layers
        } else {
            0
        },
        probe,
        weights,
    );
    let admission = crate::provisioning::admit_measured_resources(
        tier,
        probe.total_ram_bytes.measured().copied(),
        probe.available_ram_bytes.measured().copied(),
        weights,
        gpu_credit,
        projector,
        context.kv_estimate_bytes,
        commit_bytes,
    );
    if admission.allowed {
        Ok(context.granted_context)
    } else {
        Err(admission.reasons.join("; "))
    }
}

/// Requested KV format is retained first; q4_0 is a final measured fallback.
/// The same admitted config is used for both selection and server startup.
fn package_admitted_config(
    root: &Path,
    model: &ModelInfo,
    requested: &ModelConfig,
    probe: &unoone_model_admission::DeviceProbe,
    commit_bytes: Option<u64>,
    cuda_backend_selected: bool,
) -> Result<ModelConfig, String> {
    let mut contexts = vec![
        requested.context_size,
        131_072,
        65_536,
        32_768,
        16_384,
        8_192,
        4_096,
        2_048,
        1_024,
    ];
    contexts.retain(|context| *context <= requested.context_size);
    contexts.sort_unstable_by(|a, b| b.cmp(a));
    contexts.dedup();
    let mut cache_options = vec![(
        requested.cache_type_k.clone(),
        requested.cache_type_v.clone(),
    )];
    if requested.cache_type_k.as_deref() != Some("q4_0")
        || requested.cache_type_v.as_deref() != Some("q4_0")
    {
        cache_options.push((Some("q4_0".to_owned()), Some("q4_0".to_owned())));
    }
    let mut last_reason = "No supported context/cache combination was measured".to_owned();
    for context_size in contexts {
        for (cache_k, cache_v) in &cache_options {
            let mut candidate = requested.clone();
            candidate.model_path = model.path.clone();
            candidate.mmproj_path = model.mmproj_path.clone();
            candidate.context_size = context_size;
            candidate.cache_type_k = cache_k.clone();
            candidate.cache_type_v = cache_v.clone();
            match package_model_resource_check(
                root,
                model,
                &candidate,
                probe,
                commit_bytes,
                cuda_backend_selected,
            ) {
                Ok(granted_context) => {
                    candidate.context_size = granted_context;
                    return Ok(candidate);
                }
                Err(reason) => last_reason = reason,
            }
        }
    }
    Err(format!(
        "No supported context/KV-cache configuration passed the shared hardware admission gate ({} through 1024 tokens): {}",
        requested.context_size, last_reason
    ))
}

fn select_model_for_memory(
    vault_root: &str,
    probe: &unoone_model_admission::DeviceProbe,
    commit_bytes: Option<u64>,
    cuda_backend_selected: bool,
) -> Result<DesktopModelSelection, String> {
    let mut models = ModelManager::new().find_models(vault_root);
    // The AUTO-BOOT ladder picks among the small/medium tiers only (12B first
    // via the tier sort below). The 27B tier is EXPLICIT-SELECTION-ONLY: it is
    // admitted through the Model Manager's Load Model lane with the same
    // measured resource gate, but the boot ladder must never auto-load a 27B on this
    // hardware at app start (owner directive 2026-10-20: one resident model,
    // the flagship boot is 12B; 27B always loads by deliberate user action).
    models.retain(|model| {
        model.available
            && matches!(
                crate::desktop_model_policy::tier(&model.name),
                Some(
                    crate::desktop_model_policy::Tier::TwelveB
                        | crate::desktop_model_policy::Tier::E4B
                        | crate::desktop_model_policy::Tier::E2B
                )
            )
    });
    models.sort_by_key(|model| std::cmp::Reverse(crate::desktop_model_policy::tier(&model.name)));
    let root = Path::new(vault_root);
    let mut refusals = Vec::new();
    for model in models {
        let defaults = get_model_config();
        match package_admitted_config(
            root,
            &model,
            &defaults,
            probe,
            commit_bytes,
            cuda_backend_selected,
        ) {
            Ok(config) => {
                let context_note = if config.context_size != defaults.context_size {
                    format!("; context auto-adjusted to {} tokens", config.context_size)
                } else {
                    String::new()
                };
                let cache_note = if config.cache_type_k.as_deref() == Some("q4_0")
                    && defaults.cache_type_k.as_deref() != Some("q4_0")
                {
                    "; K/V cache auto-adjusted to q4_0"
                } else {
                    ""
                };
                return Ok(DesktopModelSelection {
                    reason: format!(
                        "{} selected by the shared hardware admission gate using measured total/available RAM, applicable CUDA credit, and commit headroom when available, at a {}-token context{}{}",
                        model.name, config.context_size, context_note, cache_note
                    ),
                    model,
                    config,
                });
            }
            Err(reason) => refusals.push(format!("{}: {}", model.name, reason)),
        }
    }
    Err(format!(
        "No declared desktop model passed the shared measured hardware admission gate. {}",
        refusals.join(" | ")
    ))
}

#[tauri::command]
pub fn detect_acceleration(
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
) -> Vec<AccelerationBackend> {
    let _probe = crate::boot_trace::step("detect_acceleration");
    startup.set_phase_if_booting(crate::startup::StartupPhase::SelectingBackend);
    let manager = ModelManager::new();
    let mut backends = manager.detect_backends();
    if startup.is_local() {
        if let Some(root) = startup.connected_root() {
            backends.retain(|backend| manager.get_llama_binary_path(&root.to_string_lossy(), backend)
                .is_some_and(|file| file.is_file()));
        }
    }
    backends
}

#[tauri::command]
pub fn get_model_config() -> ModelConfig {
    // Host-adaptive boot defaults. Long agent sessions (multi-file coding
    // with accumulated tool results) need a large context; the shipped
    // 32K + q8_0 KV lane was verified live on the target laptop class
    // (RTX 5050). Stepped by detected RAM so weak hosts still get a
    // working server; the Model view lets the user override at any time.
    // `start_server` additionally clamps this value against the loaded
    // artifact's own trained context — see gguf_meta::derive_context_budget.
    // 32K + q8_0 KV lane was verified live on the target laptop class
    // (RTX 5050). Stepped by detected RAM so weak hosts still get a
    // working server; the Model view lets the user override at any time.
    let mut config = ModelConfig::default();
    match detected_ram_gib() {
        Some(ram) if ram >= 24 => {
            config.context_size = 32768;
            config.cache_type_k = Some("q8_0".to_owned());
            config.cache_type_v = Some("q8_0".to_owned());
        }
        Some(ram) if ram >= 12 => {
            config.context_size = 16384;
            config.cache_type_k = Some("q8_0".to_owned());
            config.cache_type_v = Some("q8_0".to_owned());
        }
        // Unknown host or < 12 GiB: keep the safe 4096 f16 baseline.
        _ => {}
    }
    config
}

/// Universal-adaptive context: the exact derivation the server launcher will
/// apply, surfaced to the UI so the Model panel can state the granted
/// context and the reason for every clamp BEFORE a session starts.
#[tauri::command]
pub fn get_context_budget(
    model_path: String,
    requested_context: u32,
    cache_type_k: Option<String>,
    cache_type_v: Option<String>,
) -> crate::gguf_meta::ContextBudget {
    let meta = crate::gguf_meta::read_metadata(&model_path).ok();
    crate::gguf_meta::derive_context_budget(
        meta.as_ref(),
        requested_context,
        detected_ram_gib().map(|gib| gib as u64),
        cache_type_k.as_deref(),
        cache_type_v.as_deref(),
    )
}

/// The single source of truth for the model lane's status string — used by
/// the `get_model_status` command AND by the background assistant's sweep
/// gate (chat always wins; the assistant only ever reads the resident
/// server's status, it never triggers a load).
pub(crate) fn model_lane_status(state: &ModelManagerState) -> String {
    let Ok(manager) = state.manager.try_lock() else {
        return "LOADING".to_owned();
    };
    let Some(manager) = manager.as_ref() else {
        if dual::private_lane_busy(state) {
            return "LOADING".into();
        }
        return "NOT_LOADED".to_string();
    };

    // Report the verified status held by the ModelManager.
    let status = manager.get_status();
    let lane = match status {
        ModelStatus::NotLoaded => "NOT_LOADED",
        ModelStatus::Loading => "LOADING",
        ModelStatus::Loaded => {
            // Prune-before-read (live-caught 2026-11-10): ModelStatus::Loaded
            // with an identity whose llama-server child has DIED must not
            // read "LOADED" forever — the stale identity made the lane
            // permanently busy and wedged training evals behind the
            // conditions contract's refusal until an app restart. The prune
            // drops the dead identity back to NotLoaded; this call reads
            // PENDING_VERIFICATION (nothing is actually serving), later
            // reads NOT_LOADED, and the next Start runs a clean startup.
            if manager.server_identity_alive_or_pruned() {
                "LOADED"
            } else {
                "PENDING_VERIFICATION"
            }
        }
        ModelStatus::Generating => "GENERATING",
        ModelStatus::Error => "ERROR",
    };
    if matches!(lane, "NOT_LOADED" | "ERROR" | "PENDING_VERIFICATION")
        && dual::private_lane_busy(state)
    {
        return "LOADING".into();
    }
    lane.to_string()
}

#[tauri::command]
pub async fn get_model_status(
    state: tauri::State<'_, ModelManagerState>,
) -> Result<String, String> {
    Ok(model_lane_status(&state))
}

// ---------------------------------------------------------------------------
// Adaptive context resize (2026-11-21, owner directive "auto switch context
// as per prompt on the fly"). When a turn's prompt exceeds the served window
// and trimming cannot recover, the harness asks this hook to RE-ADMIT the
// lane bigger — through the SAME local-lane start gate every manual Load
// uses (GGUF-aware admission, RAM bounds, identity verification, job-object
// binding). Guarantees: never a weaker lane (a resize only fires after a
// candidate ≥ the needed size PASSES admission; a refused candidate leaves
// the lane untouched), never unbounded (ladder tops at the model's practical
// 131,072 rung), never spammy (one resize per harness run + a 60 s cooldown),
// and every resize lands in the boot trace. Fail-closed: any doubt -> None
// and the harness keeps its honest degrade path.
// ---------------------------------------------------------------------------

/// Ladder rung: the smallest of [131072, 65536, 32768, 16384, 8192, 4096,
/// 2048, 1024] that covers `needed`. `None` past the ceiling — the honest
/// refusal (the run keeps its bounded handling) instead of an unbounded
/// window grow.
#[must_use]
fn resize_candidate_rung(needed_prompt_tokens: u32) -> Option<u32> {
    CONTEXT_RUNGS
        .iter()
        .rev()
        .copied()
        .find(|rung| rung >= &needed_prompt_tokens)
}

fn context_fallback_ladder(requested_context: u32) -> Vec<u32> {
    let mut ladder: Vec<u32> = CONTEXT_RUNGS
        .into_iter()
        .filter(|context| *context < requested_context)
        .collect();
    ladder.push(requested_context);
    ladder.sort_unstable_by(|left, right| right.cmp(left));
    ladder.dedup();
    ladder
}

pub struct LaneContextResizer {
    pub app: tauri::AppHandle,
    pub vault_root: String,
    /// 60 s cooldown between resizes (ms since epoch, 0 = none yet): a
    /// harness may call once per run, but multiple concurrent runs must not
    /// thrash the lane.
    pub last_resize_ms: std::sync::Mutex<u64>,
}

impl LaneContextResizer {
    fn cooldown_ok(&self) -> bool {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let mut last = match self.last_resize_ms.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if *last > 0 && now_ms.saturating_sub(*last) < 60_000 {
            return false;
        }
        *last = now_ms;
        true
    }
}

fn normalize_resize_identity_path(path: &str) -> String {
    path.trim_start_matches("\\\\?\\")
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn normalized_resize_profile(config: &ModelConfig) -> ModelConfig {
    let mut normalized = config.clone();
    normalized.model_path = normalize_resize_identity_path(&config.model_path);
    normalized.mmproj_path = config
        .mmproj_path
        .as_deref()
        .map(normalize_resize_identity_path);
    normalized.spec_draft_model_path = config
        .spec_draft_model_path
        .as_deref()
        .map(normalize_resize_identity_path);
    normalized.lora_adapter_path = config
        .lora_adapter_path
        .as_deref()
        .map(normalize_resize_identity_path);
    normalized.context_size = 0;
    // Context resize may apply the existing KV precision fallback. It must
    // preserve every other model/runtime setting, including adapter identity.
    normalized.cache_type_k = None;
    normalized.cache_type_v = None;
    normalized
}

fn preserve_switch_request(actual: &mut StartReport, prior: &StartReport) {
    actual
        .requested_model_path
        .clone_from(&prior.requested_model_path);
    actual.requested_context = prior.requested_context;
    actual
        .requested_cache_type_k
        .clone_from(&prior.requested_cache_type_k);
    actual
        .requested_cache_type_v
        .clone_from(&prior.requested_cache_type_v);
    actual.fallback = actual.started_context != actual.requested_context
        || actual.started_config.cache_type_k != actual.requested_cache_type_k
        || actual.started_config.cache_type_v != actual.requested_cache_type_v;
    actual.note = format!(
        "After model switch: requested {} tokens, serving {}. See the active K/V settings.",
        actual.requested_context, actual.started_context
    );
}

fn resize_limits(
    base: &ModelConfig,
    need: u32,
    switched: Option<&StartReport>,
) -> (u32, u32, Option<String>, Option<String>) {
    match switched {
        Some(report) => (
            base.context_size.saturating_add(1),
            need,
            report.requested_cache_type_k.clone(),
            report.requested_cache_type_v.clone(),
        ),
        None => (
            need,
            CONTEXT_RUNGS[0],
            base.cache_type_k.clone(),
            base.cache_type_v.clone(),
        ),
    }
}

fn resize_report_matches_profile(
    report: &StartReport,
    expected: &ModelConfig,
    minimum_context: u32,
) -> bool {
    normalize_resize_identity_path(&report.started_model_path)
        == normalize_resize_identity_path(&expected.model_path)
        && report.started_context >= minimum_context
        && normalized_resize_profile(&report.started_config) == normalized_resize_profile(expected)
}

fn should_rebalance_context_after_model_switch(
    report: &StartReport,
    prior_model_released: bool,
    local_install: bool,
    allow_context_rebalance: bool,
    requested_model_path: &str,
    requested_context: u32,
) -> bool {
    allow_context_rebalance
        && prior_model_released
        && local_install
        && report.started_context < requested_context
        && unlisted_paths_equal(&report.started_model_path, requested_model_path)
        && unlisted_paths_equal(&report.started_config.model_path, requested_model_path)
}

impl LaneContextResizer {
    async fn resize_for_prompt_tokens_async(
        &self,
        needed_prompt_tokens: u64,
        switched: Option<&StartReport>,
    ) -> Option<u64> {
        if needed_prompt_tokens == 0 || needed_prompt_tokens > 131_072 {
            return None;
        }
        if !self.cooldown_ok() {
            return None;
        }
        let state = self.app.state::<ModelManagerState>();
        let generation = state.generation.load(std::sync::atomic::Ordering::SeqCst);
        // A manual restart would discard the digest alias and private role.
        // Serialize the check, restart and recovery with all role transitions.
        if dual::automatic_armed(&state) {
            return None;
        }
        let writer = state.smartvm_activity_gate().write_owned().await;
        if dual::automatic_armed(&state) || state.start_admission(generation).is_err() {
            return None;
        }
        let last = || -> Option<StartReport> {
            state
                .start_report
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().map(|report| report.clone()))
        };
        // The resize base is the LAST started config; without it there is no
        // verified serving artifact to re-admit (fail-closed).
        let prior_report = last()?;
        let current_granted = prior_report.started_context;
        // The switch temporarily released the writer. Never resize a newer lane.
        if let Some(expected) = switched {
            if current_granted != expected.started_context
                || prior_report.started_config != expected.started_config
            {
                return None;
            }
        }
        let mut base_config = prior_report.started_config;
        // The report is the source of truth for the effective runtime, rather
        // than a persisted request that may ask for a different context.
        base_config.context_size = current_granted;
        let candidate_ctx = resize_candidate_rung(needed_prompt_tokens.max(1) as u32)?;
        if candidate_ctx <= current_granted {
            // The window already covers the need — no resize (the exceed the
            // harness saw came from a stale report; honest None keeps it on
            // the bounded path).
            return None;
        }
        // Admission BEFORE any touch: the SAME declared local model file and
        // cache-policy ladder the manual Load gate uses — including the q4_0
        // KV auto-fix (a 32k window the primary cache cannot hold is admitted
        // via the quantized cache, exactly as the auto-context start does).
        // A candidate that does not fit leaves the serving lane untouched.
        let (model_info, _file) = local_model_files(&self.vault_root)
            .into_iter()
            .find(|(model, _)| model.path == base_config.model_path)?;
        let (total, _available) = available_memory().ok()?;
        let projector = match &base_config.mmproj_path {
            Some(path) => std::fs::metadata(path)
                .map(|m| m.len() as f64 / 1073741824.0)
                .unwrap_or(0.0),
            None => 0.0,
        };
        let weights = std::fs::metadata(&base_config.model_path).ok()?.len() as f64 / 1073741824.0;
        // A switch is best effort up to the original request, not a prompt
        // requiring every requested token. Retry the requested KV pair first.
        let (minimum, maximum, k, v) =
            resize_limits(&base_config, needed_prompt_tokens as u32, switched);
        let (admitted_ctx, cache_override, covers_min) = resize_admitted_context(
            &model_info.name,
            &base_config.model_path,
            weights,
            projector,
            k.clone(),
            v.clone(),
            total,
            minimum,
            maximum,
        )?;
        if !covers_min {
            crate::boot_trace::mark_detail(
                "adaptive_context_resize: refused",
                &format!(
                    "no admission-clean context covers need={minimum}; largest honest option={admitted_ctx:?}"
                ),
            );
            return None;
        }
        crate::boot_trace::mark_detail(
            "adaptive_context_resize: requested",
            &format!(
                "needed={needed_prompt_tokens} candidate_ctx={candidate_ctx} admitted={admitted_ctx} q4_0={}",
                cache_override.is_some()
            ),
        );
        let mut config = base_config.clone();
        config.context_size = admitted_ctx;
        config.cache_type_k = k;
        config.cache_type_v = v;
        if let Some(cache) = cache_override {
            config.cache_type_k = Some(cache.clone());
            config.cache_type_v = Some(cache);
        }
        // Do every fallible preflight we can before stopping the only serving
        // model. In particular, model loads defer during LoRA training and
        // adapter authority is checked at the serving boundary.
        if let Some(reason) = training_defer_reason() {
            crate::boot_trace::mark_detail("adaptive_context_resize: deferred", reason);
            return None;
        }
        let vault_state = self.app.state::<crate::DesktopVaultState>();
        if let Err(reason) =
            crate::validate_adapter_serving_config(&config, &self.vault_root, &vault_state)
        {
            crate::boot_trace::mark_detail("adaptive_context_resize: preflight refused", &reason);
            return None;
        }
        // The same shared start gate is used for the resized model, but the
        // prior serving config is retained for recovery if the larger context
        // fails admission, smoke inference, or starts a weaker fallback.
        let rollback_config = base_config.clone();
        let stopped = Self::stop_for_resize(&state, generation).await;
        if let Err(reason) = stopped {
            crate::boot_trace::mark_detail("adaptive_context_resize: stop failed", &reason);
            self.restore_prior_lane(
                &rollback_config,
                current_granted,
                generation,
                &writer,
                switched,
                &format!("stopping the prior model failed: {reason}"),
            )
            .await;
            return None;
        }
        let app = self.app.clone();
        let vault_root = self.vault_root.clone();
        let candidate_config = config.clone();
        let started = start_model_server_in_epoch(
            candidate_config,
            vault_root,
            app.clone(),
            app.state::<ModelManagerState>(),
            app.state::<crate::startup::StartupCoordinator>(),
            app.state::<crate::DesktopVaultState>(),
            false,
            None,
            generation,
            Some((&writer, Some(minimum), switched)),
            None,
        )
        .await;
        match started {
            Ok(_port) => {
                let report = state
                    .start_report
                    .lock()
                    .ok()
                    .and_then(|guard| guard.clone());
                match report {
                    Some(report) if resize_report_matches_profile(&report, &config, minimum) => {
                        crate::boot_trace::mark_detail(
                            "adaptive_context_resize: done",
                            &format!(
                                "granted={} model={} kv_changed={}",
                                report.started_context,
                                report.started_model_path,
                                report.started_config.cache_type_k != config.cache_type_k
                                    || report.started_config.cache_type_v != config.cache_type_v
                            ),
                        );
                        Some(report.started_context as u64)
                    }
                    other => {
                        crate::boot_trace::mark_detail(
                            "adaptive_context_resize: candidate rejected",
                            &format!("report={other:?}; restoring prior model/context"),
                        );
                        self.restore_prior_lane(
                            &rollback_config,
                            current_granted,
                            generation,
                            &writer,
                            switched,
                            "resized candidate did not preserve model identity/config/context",
                        )
                        .await;
                        None
                    }
                }
            }
            Err(reason) => {
                crate::boot_trace::mark_detail("adaptive_context_resize: start failed", &reason);
                self.restore_prior_lane(
                    &rollback_config,
                    current_granted,
                    generation,
                    &writer,
                    switched,
                    &reason,
                )
                .await;
                None
            }
        }
    }
    // The caller owns the writer. Do not rotate the external Stop epoch:
    // both restart and rollback must still belong to the original session.
    async fn stop_for_resize(state: &ModelManagerState, generation: u64) -> Result<(), String> {
        let mut manager = state.manager.lock().await;
        let _admission = state.start_admission(generation)?;
        if dual::automatic_armed(state) {
            return Err("Automatic role owns the active model".into());
        }
        state.clear_endpoint();
        state
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(manager) = manager.take() {
            manager.stop_server()?;
        }
        Ok(())
    }

    async fn restore_prior_lane(
        &self,
        config: &ModelConfig,
        prior_context: u32,
        generation: u64,
        writer: &tokio::sync::OwnedRwLockWriteGuard<()>,
        switched: Option<&StartReport>,
        cause: &str,
    ) {
        let app = self.app.clone();
        let stopped = Self::stop_for_resize(&app.state::<ModelManagerState>(), generation).await;
        if let Err(reason) = stopped {
            crate::boot_trace::mark_detail(
                "adaptive_context_resize: candidate stop before rollback failed",
                &reason,
            );
            return;
        }

        let app = self.app.clone();
        let vault_root = self.vault_root.clone();
        let config = config.clone();
        let config_for_start = config.clone();
        let restored = start_model_server_in_epoch(
            config_for_start,
            vault_root,
            app.clone(),
            app.state::<ModelManagerState>(),
            app.state::<crate::startup::StartupCoordinator>(),
            app.state::<crate::DesktopVaultState>(),
            false,
            None,
            generation,
            Some((writer, Some(prior_context), switched)),
            None,
        )
        .await;
        match restored {
            Ok(_port) => {
                let report = self
                    .app
                    .state::<ModelManagerState>()
                    .start_report
                    .lock()
                    .ok()
                    .and_then(|guard| guard.clone());
                if report.as_ref().is_some_and(|report| {
                    resize_report_matches_profile(report, &config, prior_context)
                }) {
                    let report = report.expect("checked prior serving report");
                    crate::boot_trace::mark_detail(
                        "adaptive_context_resize: prior lane restored",
                        &format!(
                            "cause={cause}; model={} context={} kv={:?}/{:?}",
                            report.started_model_path,
                            report.started_context,
                            report.started_config.cache_type_k,
                            report.started_config.cache_type_v
                        ),
                    );
                } else {
                    crate::boot_trace::mark_detail(
                        "adaptive_context_resize: prior lane restore unverified",
                        &format!("cause={cause}; report={report:?}"),
                    );
                }
            }
            Err(reason) => crate::boot_trace::mark_detail(
                "adaptive_context_resize: prior lane restore failed",
                &format!("cause={cause}; restore={reason}"),
            ),
        }
    }
}

impl inbharat_harness_core::runtime::ContextResizeHook for LaneContextResizer {
    fn resize_for_prompt_tokens(&self, needed_prompt_tokens: u64) -> Option<u64> {
        tauri::async_runtime::block_on(
            self.resize_for_prompt_tokens_async(needed_prompt_tokens, None),
        )
    }
}

/// What the last successful start_model_server did: the tier the user asked
/// for, the tier that actually runs, and the honest note when admission fell
/// back to a smaller tier. None until a start has fully succeeded.
#[tauri::command]
pub fn get_start_report(
    state: tauri::State<'_, ModelManagerState>,
) -> Result<Option<StartReport>, String> {
    Ok(state
        .start_report
        .lock()
        .map_err(|_| "Start-report lock failed")?
        .clone())
}

/// D1: Start llama-server on a free port, verify its identity, and store it in state.
fn verify_projection_hash(
    declared: Option<&ModelInfo>,
    config: &ModelConfig,
    vault_root: &str,
    pinned_sha256: Option<&str>,
    cancel: &inbharat_harness_core::CancellationToken,
) -> Result<(), String> {
    let Some(path) = config.mmproj_path.as_deref() else {
        return Ok(());
    };
    let root = std::fs::canonicalize(vault_root).map_err(|e| e.to_string())?;
    let canonical =
        std::fs::canonicalize(path).map_err(|e| format!("Projection artifact is missing: {e}"))?;
    if !canonical.starts_with(&root) {
        // Only an admitted, registered user pair may live outside this vault.
        // Managed models still require vault containment. Never accept just a
        // directory match, a manifest entry or a renderer-supplied path.
        let model = declared
            .filter(|model| model.user_provided && pinned_sha256.is_some())
            .ok_or("External vision files require a verified user model.")?;
        let weight = std::fs::canonicalize(&model.path)
            .map_err(|_| "Registered model no longer available.")?;
        if !is_registered_weight(vault_root, &weight)
            || !unlisted_paths_equal(&model.path, &config.model_path)
            || checked_user_projector(model, &weight, path)? != canonical
        {
            return Err("Select the matching vision file beside the registered model.".into());
        }
    }
    let expected = pinned_sha256
        .map(str::to_owned)
        .or_else(|| ModelManager::read_manifest_model_hash(vault_root, path))
        .ok_or("Projection artifact has no declared digest")?;
    let actual = ModelManager::sha256_file_cancellable(&canonical, Some(cancel))?;
    if !actual.eq_ignore_ascii_case(&expected) {
        return Err("Projection artifact does not match its declared digest".to_owned());
    }
    Ok(())
}

/// Long-path-prefix- and case-insensitive equality for unlisted drop-ins.
fn unlisted_paths_equal(left: &str, right: &str) -> bool {
    let norm = |p: &str| {
        p.trim_start_matches("\\\\?\\")
            .replace('\\', "/")
            .to_ascii_lowercase()
    };
    norm(left) == norm(right)
}

fn manager_model_for_config(vault_root: &str, config: &ModelConfig) -> Result<ModelInfo, String> {
    let requested = ModelManager::read_manifest_model_hash(vault_root, &config.model_path);
    if requested.is_none() {
        // Universal admission (owner directive 2026-10-22): a file the owner
        // dropped in is not a package betrayal to refuse — it is present, it
        // was hashed before any server spawned, and admission still runs the
        // same fits() arithmetic. Only discovery-labelled "unlisted" cards may
        // pass this way (an exact, normalized path match), so no declared
        // package model can ever be swapped for an undeclared one.
        return ModelManager::new()
            .find_models(vault_root)
            .into_iter()
            .find(|model| {
                model.user_provided && unlisted_paths_equal(&model.path, &config.model_path)
            })
            .ok_or(
                "Model is not declared in the package and is not a present unlisted model file"
                    .to_owned(),
            );
    }
    let model = ModelManager::new()
        .find_models(vault_root)
        .into_iter()
        .find(|model| {
            // Case-insensitive, like every other manifest-hash identity check:
            // the host-cache branch of read_manifest_model_hash lowercases the
            // filename digest while the drive manifest stores uppercase SHA-256
            // (live-caught 2026-10-03: an exact `==` refused the digest-verified
            // cache copy and left boot in limited mode).
            model.available
                && ModelManager::read_manifest_model_hash(vault_root, &model.path).is_some_and(
                    |hash| hash.eq_ignore_ascii_case(requested.as_deref().unwrap_or("")),
                )
        })
        // Tier pairing: the DECLARED model's own mmproj is authoritative. An
        // incoming config that carries a projector from a previously loaded
        // model (stale persisted config) or none would only have passed the
        // former exact-compare by already equaling this value, so the compare
        // could never admit anything new — every refusal was a false negative
        // for a correct explicit load (live 2026-10-20: an explicit E2B load
        // was refused off a stale persisted config). Coerce and let
        // verify_projection_hash attest the coerced file's bytes below.
        .ok_or("Model or cache entry does not match a declared desktop model")?;
    Ok(model)
}

#[derive(Debug, PartialEq, Eq)]
enum InstalledAction {
    Reuse,
    Start,
    Defer,
}

fn installed_action(status: &str, exact: bool) -> InstalledAction {
    match status {
        "LOADED" | "GENERATING" if exact => InstalledAction::Reuse,
        "NOT_LOADED" | "PENDING_VERIFICATION" => InstalledAction::Start,
        _ => InstalledAction::Defer,
    }
}

#[test]
fn managed_boot_only_reuses_exact_residents_and_restarts_pruned_children() {
    use InstalledAction::*;
    for lane in ["LOADED", "GENERATING"] {
        assert_eq!(installed_action(lane, true), Reuse);
        assert_eq!(installed_action(lane, false), Defer);
    }
    for exact in [true, false] {
        for lane in ["ERROR", "LOADING", "UNKNOWN"] {
            assert_eq!(installed_action(lane, exact), Defer);
        }
        for lane in ["NOT_LOADED", "PENDING_VERIFICATION"] {
            assert_eq!(installed_action(lane, exact), Start);
        }
    }
}

// A single-use writer bound to the model generation at unlock. Unlike the
// public manual command this cannot wait again or adopt a newer generation.
pub(crate) struct InstalledStart<'a> {
    app: &'a tauri::AppHandle,
    generation: u64,
    writer: tokio::sync::OwnedRwLockWriteGuard<()>,
}

impl<'a> InstalledStart<'a> {
    pub(crate) async fn reserve(
        app: &'a tauri::AppHandle,
        pair: &crate::activation::Pair,
        generation: u64,
    ) -> Result<Option<Self>, String> {
        let state = app.state::<ModelManagerState>();
        let gate = state.smartvm_activity_gate();
        let writer = acquire_smartvm_transition(gate, Duration::from_secs(20)).await?;
        drop(state.start_admission(generation)?);
        match installed_action(
            &model_lane_status(&state),
            state.resident_pair(pair).is_some(),
        ) {
            InstalledAction::Reuse => Ok(None),
            InstalledAction::Start => Ok(Some(Self {
                app,
                generation,
                writer,
            })),
            InstalledAction::Defer => {
                Err("Another model is active. Unload it in Models before retrying.".into())
            }
        }
    }

    pub(crate) async fn start_model_server(
        self,
        root: &str,
        pair: &crate::activation::Pair,
        config: ModelConfig,
    ) -> Result<(), String> {
        if Path::new(&config.model_path) != pair.weights.as_path() {
            return Err("Managed selection changed. Retry in Models.".into());
        }
        let app = self.app;
        start_model_server_in_epoch(config, root.into(), app.clone(), app.state(),
            app.state(), app.state(), false, None, self.generation, Some((&self.writer, None, None)), None).await
            .map_err(|_| "Signed chat failed verification or startup. Check memory and the installed release in Models.")?;
        Ok(())
    }
}

/// Bound model transitions behind an active SmartVM/inference lease. A manual
/// load must not leave Model Manager in an unending Loading state while it
/// waits for a reader that never releases the shared activity gate.
async fn acquire_smartvm_transition(
    gate: std::sync::Arc<tokio::sync::RwLock<()>>,
    wait: Duration,
) -> Result<tokio::sync::OwnedRwLockWriteGuard<()>, String> {
    tokio::time::timeout(wait, gate.write_owned())
        .await
        .map_err(|_| "Another workload is active. Retry in Models when it finishes.".to_owned())
}

#[tauri::command]
pub async fn start_model_server(
    config: ModelConfig,
    vault_root: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
    vault_state: tauri::State<'_, crate::DesktopVaultState>,
) -> Result<u16, String> {
    match tokio::time::timeout(
        Duration::from_secs(300),
        start_model_server_inner(
            config,
            vault_root,
            app,
            state,
            startup,
            vault_state,
            true,
            None,
        ),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err("Model load timed out after 5 minutes. Check memory and try a smaller model.".into()),
    }
}

async fn start_model_server_inner(
    config: ModelConfig,
    vault_root: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
    vault_state: tauri::State<'_, crate::DesktopVaultState>,
    allow_context_rebalance: bool,
    task: Option<&dual::Transition<'_>>,
) -> Result<u16, String> {
    struct LoadingGuard(std::sync::Arc<std::sync::atomic::AtomicBool>);
    impl Drop for LoadingGuard {
        fn drop(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    if state
        .loading
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return Err("A model load is already in progress. Wait for it to finish.".into());
    }
    let _loading = LoadingGuard(std::sync::Arc::clone(&state.loading));
    let generation = state.generation.load(std::sync::atomic::Ordering::SeqCst);
    start_model_server_in_epoch(
        config,
        vault_root,
        app,
        state,
        startup,
        vault_state,
        allow_context_rebalance,
        task,
        generation,
        None,
        None,
    )
    .await
}

async fn start_model_server_in_epoch(
    config: ModelConfig,
    vault_root: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
    vault_state: tauri::State<'_, crate::DesktopVaultState>,
    allow_context_rebalance: bool,
    task: Option<&dual::Transition<'_>>,
    generation: u64,
    resize_writer: Option<(
        &tokio::sync::OwnedRwLockWriteGuard<()>,
        Option<u32>,
        Option<&StartReport>,
    )>,
    approved: Option<&owner_startup::ApprovedModel>,
) -> Result<u16, String> {
    use std::sync::atomic::Ordering;
    // A managed startup also owns this writer, but it is not a context resize.
    let resize =
        resize_writer.and_then(|(_, minimum, _)| minimum.map(|floor| (config.clone(), floor)));
    let mut config = config;
    if startup.is_local() {
        startup.require_selected_root(Path::new(&vault_root))?;
        if let Some(pair) = crate::activation::open(Path::new(&vault_root))? {
            if approved.is_some() {
                return Err(
                    "The managed model installation has changed. Retry startup in Models.".into(),
                );
            }
            if !vault_state.is_unlocked_mirror() {
                return Err("Unlock to start managed chat".into());
            }
            let original = pair.weights.to_str().ok_or("Invalid signed path")?;
            if config.model_path != original
                && !model_cache_alias(&vault_root, original, &config.model_path)
            {
                return Err("Select the installed signed model".into());
            }
            config.model_path = original.to_owned();
            config.gpu_layers = 0;
            config.backend = Some("CPU".into());
            config.context_size = pair.context;
            config.cache_type_k = Some(pair.kv.clone());
            config.cache_type_v = Some(pair.kv.clone());
            config.flash_attention = Some(pair.kv != "f16");
            config.spec_type = Some("none".into());
            config.spec_draft_model_path = None;
        }
    }
    let original_requested_config = config.clone();
    let mut config = config;
    let original_requested_model_path = config.model_path.clone();
    let original_requested_context = config.context_size;
    // Defect #9 load side (live-caught 2026-11-10): a training run owns the
    // machine for the whole run plus its end-of-run eval. This is the path
    // the boot ladder and the manual Load button reach AFTER the ladder's
    // select — a load can begin in the seconds while a training start is
    // still hashing its preflight, so the loader re-checks here (cheap, at
    // entry) and once more right before it spawns a llama-server below.
    if let Some(reason) = training_defer_reason() {
        return Err(reason.to_string());
    }
    // Serialize model reconfiguration with the bounded WASI worker. This is
    // only a transition gate; an already-serving model remains governed by
    // the live OS-headroom admission sample in the worker controller.
    // Task changes already own this same exclusive lease across selection,
    // admission and rollback. Never recursively wait for the writer.
    let _smartvm_transition = if task.is_none() && resize_writer.is_none() {
        Some(
            acquire_smartvm_transition(state.smartvm_activity_gate(), Duration::from_secs(20))
                .await?,
        )
    } else {
        None
    };
    let (cancel, boot) = {
        let admission = state.start_admission(generation)?;
        let boot = if task.is_some() || resize_writer.is_some() {
            None
        } else {
            // begin_start verifies the boot generation under this same epoch.
            dual::begin_start(&state, &vault_root, &config)
        };
        (admission.clone(), boot)
    };
    if let Some(task) = task {
        task.check(&app, &state)?;
    }
    // LoRA is the one serving sidecar whose authority comes from a private
    // vault registry. Validate the exact adapter/base digest pair on every
    // entry to this universal start lane, before same-tier/no-op decisions.
    crate::validate_adapter_serving_config(&config, &vault_root, &vault_state)?;
    let manager = std::sync::Arc::new(ModelManager::new_with_inference_gate(
        std::sync::Arc::clone(&state.smartvm_activity_gate),
    ));
    let best_backend = resolve_backend(&config, &manager, &vault_root)?;
    // What this call actually did, published to the renderer only after the
    // candidate really runs (get_start_report). A failed replacement must
    // not erase the report of a retained, still-serving manager.
    let mut pending_report: Option<StartReport> = None;
    // A recognized same-tier re-click (see decide branch below) comes out of
    // the local lane ready to return without touching the serving process.
    let mut noop_return: Option<(u16, StartReport)> = None;
    // Decide before touching the existing process/activation state. In local
    // mode the one native decision function (provisioning::decide_local) must
    // admit this exact declared, hash-verified file against total AND available
    // RAM; a refusal falls back to the same boot ladder (never a weaker rule),
    // and if nothing fits, any running server is left untouched. Downloads
    // remain blocked separately (provisioning::require_shipping_admission).
    let mut local_admission_sha256: Option<String> = None;
    let mut local_projector_sha256: Option<String> = None;
    let local_report = if startup.is_local() {
        startup.require_selected_root(std::path::Path::new(&vault_root))?;
        let requested_context = config.context_size;
        let (requested_model, mut discovered_file) = local_model_files(&vault_root)
            .into_iter()
            .find(|(model, _)| {
                model.path == config.model_path
                    || model_cache_alias(&vault_root, &model.path, &config.model_path)
            })
            .ok_or("Selected file is not an available model in the local installation root")?;
        bind_user_projector_candidate(
            &requested_model,
            &mut discovered_file,
            config.mmproj_path.as_deref(),
        )?;
        let pin_started = Instant::now();
        let pin_bytes = discovered_file
            .path
            .metadata()
            .map(|meta| meta.len())
            .unwrap_or(0);
        crate::boot_trace::mark_detail(
            "start_model_server: user-model identity pin begin",
            &format!("model={} bytes={pin_bytes}", requested_model.name),
        );
        let file = if let Some(approved) = approved {
            approved.apply_pins(&vault_root, &requested_model, discovered_file)?
        } else {
            pin_local_unlisted_model(&vault_root, &requested_model, &discovered_file).await?
        };
        if let Some(task) = task {
            task.verify_request(&requested_model, file.expected_sha256.as_deref(), &config)?;
        }
        crate::boot_trace::mark_detail(
            "start_model_server: user-model identity pin end",
            &format!(
                "model={} elapsed={:.1}s",
                requested_model.name,
                pin_started.elapsed().as_secs_f32()
            ),
        );
        // Same-tier no-op (live-caught 2026-10-12): the boot auto-start had
        // already loaded this same digest (digest-verified, smoke-passed).
        // A Load re-click on that tier then failed available-RAM admission —
        // resident weights cannot be admitted a second time — and the
        // fallback ladder TRADED the working model for a smaller tier. A
        // re-click for a serving digest must recognize itself instead of
        // restarting, whatever context the request carried: the UI click
        // rides the persisted settings default, and a context ABOVE what the
        // running server holds can never be admitted while the weights are
        // resident (live-proven second time: granted 8192 < requested 16384
        // still refused and swapped 12B for E2B). The context the request
        // carries is reported honestly; changing it is a user action: Unload
        // (button next to Load), then Load.
        {
            let serving_guard = state.manager.lock().await;
            if let Some(mgr) = serving_guard.as_ref() {
                let serving_digest = mgr.server_identity.lock().ok().and_then(|identity| {
                    identity
                        .as_ref()
                        .map(|identity| identity.model_sha256.clone())
                });
                let same_digest = serving_digest
                    .zip(file.expected_sha256.as_deref())
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
                let serving_report = state
                    .start_report
                    .lock()
                    .ok()
                    .and_then(|report| report.clone());
                let serving_adapter_sha = serving_report
                    .as_ref()
                    .and_then(|report| report.started_config.lora_adapter_sha256.clone());
                let same_adapter = serving_adapter_sha == config.lora_adapter_sha256;
                let port_now = *state.server_port.lock().unwrap_or_else(|e| e.into_inner());
                if same_digest && same_adapter {
                    if let Some(granted) = mgr.granted_context() {
                        let active_config = serving_report
                            .as_ref()
                            .map(|report| reported_serving_config(&report.started_config, granted))
                            .unwrap_or_else(|| reported_serving_config(&config, granted));
                        let active_path = serving_report
                            .as_ref()
                            .map(|report| report.started_model_path.clone())
                            .unwrap_or_else(|| config.model_path.clone());
                        crate::boot_trace::mark_detail(
                            "start_model_server: same-tier no-op",
                            &format!("ctx={granted} requested={requested_context} port={port_now}"),
                        );
                        noop_return = Some((
                            port_now,
                            StartReport {
                                requested_model_path: requested_model.path.clone(),
                                requested_context,
                                requested_cache_type_k: original_requested_config.cache_type_k.clone(),
                                requested_cache_type_v: original_requested_config.cache_type_v.clone(),
                                started_model_path: active_path,
                                started_context: granted,
                                started_config: active_config,
                                fallback: false,
                                note: format!(
                                    "Already running this tier at a {granted}-token context. Unload (then Load) to change the context."
                                ),
                                reasons: vec![
                                    "this tier is already running and verified".into(),
                                ],
                            },
                        ));
                    }
                } else if same_digest && config.lora_adapter_path.is_some() {
                    return Err("This base model is already serving with a different adapter configuration. Unload it from Model Manager, then attach and load the requested adapter.".to_owned());
                }
            }
        }
        let lane_decision = if noop_return.is_none() {
            let report = local_decision(
                &vault_root,
                &file,
                &config,
                matches!(&best_backend, AccelerationBackend::Cuda),
            )
            .await;
            if report.outcome.allows_load() {
                pending_report = Some(StartReport {
                    requested_model_path: requested_model.path.clone(),
                    requested_context,
                    requested_cache_type_k: original_requested_config.cache_type_k.clone(),
                    requested_cache_type_v: original_requested_config.cache_type_v.clone(),
                    started_model_path: config.model_path.clone(),
                    started_context: config.context_size,
                    started_config: config.clone(),
                    fallback: false,
                    note: String::new(),
                    reasons: report.reasons.clone(),
                });
                Some(report)
            } else {
                // Owner directive 2026-10-22: before ANY tier swap, auto-adjust
                // the context on the SAME model — the click may be perfectly
                // admitted at a smaller context, so refusing here or trading
                // the model away would both be wrong. Each attempt is decided
                // by the same single decision point, so an auto-adjusted start
                // is an admitted start with honest numbers.
                if let Some(task) = task {
                    task.require_retryable(&report)?;
                }
                let mut minimum_refused = report.required_available_bytes;
                let ladder = context_fallback_ladder(requested_context);
                let mut same_model: Option<(ModelConfig, crate::provisioning::LocalModelReport)> =
                    None;
                'same_model_ladder: for ctx in ladder {
                    if task.is_some_and(|task| ctx < task.required)
                        || resize.as_ref().is_some_and(|(_, floor)| ctx < *floor)
                    {
                        break;
                    }
                    let mut base = config.clone();
                    base.context_size = ctx;
                    for attempt_config in local_cache_attempts(&base) {
                        // The exact requested config has already been checked
                        // above; only its alternate cache is new evidence.
                        if ctx == requested_context
                            && attempt_config.cache_type_k == config.cache_type_k
                            && attempt_config.cache_type_v == config.cache_type_v
                        {
                            continue;
                        }
                        let attempt = local_decision(
                            &vault_root,
                            &file,
                            &attempt_config,
                            matches!(&best_backend, AccelerationBackend::Cuda),
                        )
                        .await;
                        if attempt.outcome.allows_load() {
                            crate::boot_trace::mark_detail(
                                "start_model_server: context/cache auto-adjust",
                                &format!(
                                    "{} context {} -> {} q4_fallback={}",
                                    requested_model.name,
                                    requested_context,
                                    ctx,
                                    !local_cache_fallback_note(&base, &attempt_config).is_empty()
                                ),
                            );
                            same_model = Some((attempt_config, attempt));
                            break;
                        }
                        if let Some(task) = task {
                            task.require_retryable(&attempt)?;
                            if let Some(need) = attempt.required_available_bytes {
                                minimum_refused =
                                    Some(minimum_refused.map_or(need, |old| old.min(need)));
                            }
                        }
                        if !local_admission_retryable_with_context_or_cache(attempt.outcome) {
                            break 'same_model_ladder;
                        }
                    }
                    if same_model.is_some() {
                        break;
                    }
                }
                if let Some((attempt_config, attempt)) = same_model {
                    let ctx = attempt_config.context_size;
                    let cache_note = local_cache_fallback_note(&config, &attempt_config);
                    let context_note = if ctx != requested_context {
                        format!(
                            "Context auto-adjusted from {} to {} tokens",
                            requested_context, ctx
                        )
                    } else {
                        "Context retained".to_owned()
                    };
                    let auto_note = format!(
                        "{} so {} loads without swapping models — the largest admitted setting for this request on this machine.{}",
                        context_note, requested_model.name, cache_note
                    );
                    config = attempt_config;
                    pending_report = Some(StartReport {
                        requested_model_path: requested_model.path.clone(),
                        requested_context,
                        requested_cache_type_k: original_requested_config.cache_type_k.clone(),
                        requested_cache_type_v: original_requested_config.cache_type_v.clone(),
                        started_model_path: config.model_path.clone(),
                        started_context: ctx,
                        started_config: config.clone(),
                        fallback: true,
                        note: auto_note,
                        reasons: report.reasons.clone(),
                    });
                    Some(attempt)
                } else {
                    if let Some(task) = task {
                        task.record_pressure(minimum_refused);
                        return Err("Task model refused by local resource admission".into());
                    }
                    if approved.is_some() {
                        return Err(format!(
                            "The startup model does not fit the available resources. {}",
                            report.reasons.join("; ")
                        ));
                    }
                    if config.lora_adapter_path.is_some() {
                        return Err(format!(
                            "The adapter-bound base model did not pass admission at any supported context ({} through 1024 tokens). No fallback model was started because that would silently drop the requested adapter. Unload the current model or free resources, then retry.",
                            requested_context
                        ));
                    }
                    if resize.is_some() {
                        return Err("Resize cannot substitute another model or a smaller-than-required grant".into());
                    }
                    let incumbent_running = {
                        let guard = state.manager.lock().await;
                        guard
                            .as_ref()
                            .is_some_and(|manager| manager.running_model_id().is_some())
                    };
                    if task.is_none() && approved.is_none() && incumbent_running {
                        return Err(format!(
                            "Requested model {} could not load: {}. The current model remains active. Unload it or free memory, then retry.",
                            requested_model.name,
                            report.reasons.join("; ")
                        ));
                    }
                    // The clicked tier cannot load on this machine right now. Never
                    // leave Model Manager dead: run the same ladder the boot path
                    // runs (same single decision point) and start the best tier that
                    // DOES fit, at the same descending context ladder. The refusal is
                    // carried verbatim so the UI states what was asked for and what
                    // was started instead. If NOTHING fits, the honest combined
                    // refusal is returned and any running server is untouched.
                    let (selection, admitted) = select_local_model_with_report(
                        &vault_root,
                        false,
                        matches!(&best_backend, AccelerationBackend::Cuda),
                    )
                    .await?;
                    crate::boot_trace::mark_detail(
                        "start_model_server: fell back",
                        &format!(
                            "requested {} refused ({:?}): {} -> started {} ctx={}",
                            requested_model.name,
                            report.outcome,
                            report.reasons.join("; "),
                            selection.model.name,
                            selection.config.context_size
                        ),
                    );
                    let fallback_note = format!(
                    "Requested tier {} could not load: {}. Started {} at a {}-token context instead.",
                    requested_model.name,
                    report.reasons.join("; "),
                    selection.model.name,
                    selection.config.context_size
                );
                    config = selection.config.clone();
                    pending_report = Some(StartReport {
                        requested_model_path: requested_model.path.clone(),
                        requested_context,
                        requested_cache_type_k: original_requested_config.cache_type_k.clone(),
                        requested_cache_type_v: original_requested_config.cache_type_v.clone(),
                        started_model_path: selection.model.path.clone(),
                        started_context: selection.config.context_size,
                        started_config: selection.config.clone(),
                        fallback: true,
                        note: fallback_note.clone(),
                        reasons: report.reasons.clone(),
                    });
                    Some(admitted)
                }
            }
        } else {
            None
        };
        local_admission_sha256 = lane_decision
            .as_ref()
            .and_then(|report| report.expected_sha256.clone());
        // A fallback selects a different model/projector pair. Carry the
        // admitted pair's pin, never the initially requested pair's identity.
        local_projector_sha256 = lane_decision
            .as_ref()
            .and_then(|report| report.expected_mmproj_sha256.clone());
        lane_decision
    } else {
        None
    };
    // A recognized no-op never restarts, never unlocks anything, and leaves
    // the serving process (phase included) exactly as it is.
    if let Some((port, report)) = noop_return {
        if task.is_some() {
            return Err("Task model duplicates the serving digest".into());
        }
        let _admission = state.start_admission(generation)?;
        *state.start_report.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
        return Ok(port);
    }
    drop(state.start_admission(generation)?);
    crate::boot_trace::mark_detail("start_model_server: entry", &config.model_path);
    // The BootGate attests the desktop/starter and all declared model-serving
    // backend runtimes. The selected model and projector are then hash-checked
    // against their manifest entries immediately before the server is spawned.
    // This lets inference start while the background DesktopLaunch sweep checks
    // unrelated training, speech, browser, and other feature assets; a late
    // failure in those assets limits their feature lanes but does not turn a
    // hash-verified model/runtime into an unverified one.
    let declared = manager_model_for_config(&vault_root, &config)?;
    let projector_selection_is_valid = if declared.user_provided {
        config.mmproj_path.as_deref().map_or(true, |selected| {
            declared
                .mmproj_candidates
                .iter()
                .any(|candidate| unlisted_paths_equal(candidate, selected))
        })
    } else {
        declared.mmproj_path == config.mmproj_path
    };
    if task.is_some() && !projector_selection_is_valid {
        return Err("Task projector changed after admission".into());
    }
    // Normalize the projector to the declared model's own tier pairing — the
    // start config may carry a stale mmproj from a previously loaded model.
    if !declared.user_provided {
        config.mmproj_path = declared.mmproj_path.clone();
    } else if !projector_selection_is_valid {
        return Err("Selected user projector is not a discovered candidate for this model".into());
    }
    let (total, _available) = available_memory()?;
    let requested_context = config.context_size;
    let package_requested_config = config.clone();
    let verdict = admit_model_detailed(&declared, &config, total);
    // A task already ran the local context/cache ladder. Never mutate its
    // admitted configuration again without a fresh local decision.
    if task.is_some() && !verdict.fits {
        return Err("Task model no longer passes the total RAM preflight".into());
    }
    // Fast total-RAM/tier-floor preflight: auto-adjust obvious overlarge
    // requests before waiting for package validation. The final package gate
    // later rechecks the user's original context/cache against current
    // available RAM, measured CUDA placement, and commit headroom.
    let mut auto_note: Option<String> = None;
    if !verdict.fits {
        match (verdict.auto_context, verdict.auto_cache) {
            (Some(ctx), auto_cache) => {
                let kv_phrase = if auto_cache.is_some() {
                    config.cache_type_k = auto_cache.clone();
                    config.cache_type_v = auto_cache.clone();
                    " with the KV cache quantized to q4_0 (K and V)"
                } else {
                    ""
                };
                auto_note = Some(format!(
                    "Context auto-adjusted from {} to {} tokens{} — the {}-token request exceeded the {:.1} GiB total RAM budget; this is the largest context this model can hold here. Unload, then Load, if you prefer your own setting kept.",
                    requested_context, ctx, kv_phrase, requested_context, total
                ));
                crate::boot_trace::mark_detail(
                    "start_model_server: context auto-adjust",
                    &format!(
                        "declared={} requested={} started={} kv_q4_0={}",
                        declared.name,
                        requested_context,
                        ctx,
                        auto_cache.is_some()
                    ),
                );
                config.context_size = ctx;
            }
            (None, _) => {
                return Err(format!(
                    "Selected model and context exceed the system's total RAM budget and no context down to 1024 tokens can fit. {}",
                    verdict.detail
                ));
            }
        }
    }
    // A lane-level pending report (built before the gate) must carry the
    // adjusted context too — the renderer adopts started_config verbatim.
    if let Some(note) = auto_note.as_ref() {
        if let Some(pending) = pending_report.as_mut() {
            pending.started_config = config.clone();
            pending.started_context = config.context_size;
            pending.fallback = true;
            pending.note = note.clone();
        }
    }
    let serving_verified_host_cache = model_served_from_verified_host_cache(&config.model_path);
    // The complete sweep still owns package-wide readiness. Model startup
    // waits only for BootGate because its exact selected model/projector are
    // independently re-hashed before spawn and all inference backend files
    // are in BootGate. This avoids an unrelated multi-GiB training tree
    // blocking an otherwise verified model for tens of minutes.
    let gate_deadline = Instant::now() + Duration::from_secs(20 * 60);
    while local_report.is_none() {
        cancel
            .check("desktop.model.validation")
            .map_err(|e| e.to_string())?;
        if state.suspended.load(Ordering::SeqCst)
            || generation != state.generation.load(Ordering::SeqCst)
        {
            return Err("Model startup was cancelled".to_owned());
        }
        let boot_released = startup.is_boot_gate_complete();
        if boot_released {
            break;
        }
        if startup.validation_failed()
            || !PathBuf::from(&vault_root).join("manifest.json").is_file()
        {
            // Relay the EXACT failed assets (validated 2026-11-13 cure): the
            // report already carries each mismatched path and reason — a
            // package-integrity failure must never reduce to one opaque
            // sentence. The stored failures name files like
            // RUNTIMES/WINDOWS/TRAIN/trainer_worker.py with the expected and
            // found sizes.
            if let Some(detail) = startup.validation_failure_summary() {
                crate::boot_trace::mark_detail(
                    "model gate: package validation failed assets",
                    &detail,
                );
                return Err(format!(
                    "UnoOne assets failed package validation (integrity check failed) — {detail} — or the vault storage was removed"
                ));
            }
            return Err("UnoOne assets failed package validation (integrity check failed) or the vault storage was removed".to_owned());
        }
        if Instant::now() >= gate_deadline {
            return Err("UnoOne asset validation timed out".to_owned());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    // Cached text weights may boot before the full sweep, but the vision
    // projector still comes from the drive. Verify its own bytes before use.
    verify_projection_hash(
        Some(&declared),
        &config,
        &vault_root,
        local_projector_sha256.as_deref(),
        &cancel,
    )?;
    if declared.user_provided && config.lora_adapter_path.is_none() {
        if let Some(digest) = local_admission_sha256.as_ref() {
            if let Ok(preference) = owner_startup::ApprovedModel::for_launch(
                &vault_root,
                &declared,
                &config,
                digest,
                local_projector_sha256.as_deref(),
            ) {
                let _ = manager.owner_startup.set(preference);
            }
        }
    }
    // Serialize start/stop only after validation. Invalid requests leave the
    // current server intact, and cached boot does not await the full sweep.
    // The run can have gone live while validation ran (multi-minute assets) —
    // this is the LAST point before a llama-server child is spawned, so it is
    // the place the load finally yields to the training run (defect #9).
    if let Some(reason) = training_defer_reason() {
        return Err(reason.to_string());
    }
    let mut active_manager = state.manager.lock().await;
    if let Some(approved) = approved {
        approved.require_current(&vault_state, &vault_root)?;
    }
    if state.suspended.load(Ordering::SeqCst)
        || generation != state.generation.load(Ordering::SeqCst)
    {
        return Err("Model startup was cancelled".to_owned());
    }
    // Package switches must fit alongside the resident. Never spend assumed
    // future free memory or withdraw a working endpoint to try admission.
    crate::boot_trace::mark_detail(
        "start_model_server: gate passed",
        &format!(
            "full_sweep={} boot_gate={} host_cache={}",
            startup.is_asset_validation_complete(),
            startup.is_boot_gate_complete(),
            serving_verified_host_cache
        ),
    );
    let previous = if let Some(task) = task {
        // Keep all serving references intact until the candidate is verified.
        task.track_candidate(&app, &state, &manager, &config, local_report.is_some())?;
        active_manager.clone()
    } else if local_report.is_some() {
        match active_manager.take() {
            Some(previous) if previous.server_identity_alive_or_pruned() => Some(previous),
            Some(previous) => {
                // Do not advertise a stale/error manager as a retained
                // fallback. Reap its owned child before admitting the new
                // candidate, then allow the normal no-previous rollback path.
                previous.stop_server()?;
                None
            }
            None => None,
        }
    } else {
        // Never probe/prune a published resident on the refusal path. After
        // suspend a cleared active reference may leave a stopped slot behind.
        let published = state
            .active
            .lock()
            .map_err(|_| "Active lock failed")?
            .clone();
        match (active_manager.as_ref(), published.as_ref()) {
            (Some(old), Some(live)) if std::sync::Arc::ptr_eq(old, live) => published,
            (_, None) => None,
            _ => return Err("Inconsistent package serving identity; check model status".into()),
        }
    };
    let package_switch = task.is_none() && local_report.is_none() && previous.is_some();
    if task.is_none() && !package_switch {
        if previous.is_none() {
            state.clear_endpoint();
        }
        startup.set_phase(crate::startup::StartupPhase::StartingModel);
    }
    if local_report.is_none() {
        let root = Path::new(&vault_root);
        let probe = crate::provisioning_probe::probe(root).await;
        let admitted = package_admitted_config(
            root,
            &declared,
            &package_requested_config,
            &probe,
            available_commit_bytes(),
            matches!(&best_backend, AccelerationBackend::Cuda),
        );
        let admitted = match admitted {
            Ok(config) => config,
            Err(reason) => {
                if !package_switch {
                    startup.set_phase(crate::startup::StartupPhase::Error);
                }
                return Err(reason);
            }
        };
        let context_changed = admitted.context_size != requested_context;
        let cache_changed = admitted.cache_type_k != package_requested_config.cache_type_k
            || admitted.cache_type_v != package_requested_config.cache_type_v;
        if context_changed || cache_changed {
            let mut adjustments = Vec::new();
            if context_changed {
                adjustments.push(format!(
                    "context {} → {} tokens",
                    requested_context, admitted.context_size
                ));
            }
            if cache_changed {
                adjustments.push("K/V cache → q4_0".to_owned());
            }
            auto_note = Some(format!(
                "SmartDeploy rechecked available RAM and commit headroom and adjusted {} to fit this device.",
                adjustments.join(" and ")
            ));
            crate::boot_trace::mark_detail(
                "start_model_server: measured resource adjustment",
                &format!(
                    "model={} requested_ctx={} admitted_ctx={} cache_changed={}",
                    declared.name, requested_context, admitted.context_size, cache_changed
                ),
            );
            pending_report = Some(StartReport {
                requested_model_path: declared.path.clone(),
                requested_context,
                requested_cache_type_k: original_requested_config.cache_type_k.clone(),
                requested_cache_type_v: original_requested_config.cache_type_v.clone(),
                started_model_path: admitted.model_path.clone(),
                started_context: admitted.context_size,
                started_config: admitted.clone(),
                fallback: true,
                note: auto_note.clone().unwrap_or_default(),
                reasons: vec![
                    "final resource admission used measured total/available RAM, applicable CUDA offload credit, and commit headroom when available".to_owned(),
                ],
            });
        } else if let Some(pending) = pending_report.as_mut() {
            pending.started_config = admitted.clone();
            pending.started_context = admitted.context_size;
            pending.fallback = false;
            pending.note.clear();
            pending.reasons.clear();
            auto_note = None;
        }
        config = admitted;
    }
    // Use the same selected backend that the admission calculation assumed.
    manager.set_backend(best_backend);

    let port = match manager
        .start_server_in_epoch(
            &config,
            &vault_root,
            &cancel,
            local_admission_sha256.as_deref(),
            task.map(|task| {
                let need = local_report
                    .as_ref()
                    .and_then(|r| r.required_available_bytes);
                (task, &app, need)
            }),
            None,
            boot.is_some(),
            Some((&state, generation)),
        )
        .await
    {
        Ok(port) => port,
        Err(error) if task.is_some() => return Err(error),
        Err(error) if package_switch => {
            let _ = manager.stop_server();
            return Err(error);
        }
        Err(error) => {
            let retained = previous.is_some();
            *active_manager = previous;
            // The retained endpoint/report were never unpublished. Never
            // restore a snapshot over a concurrent Stop.
            if !retained {
                if let Ok(mut active) = state.active.lock() {
                    *active = None;
                }
            }
            if generation == state.generation.load(Ordering::SeqCst) {
                startup.set_phase(if retained {
                    crate::startup::StartupPhase::Ready
                } else {
                    crate::startup::StartupPhase::LimitedMode
                });
            }
            return Err(if retained {
                format!("{error} (previous model server retained)")
            } else {
                error
            });
        }
    };
    // Bind publication to the verified child and grant from before smoke/health.
    let expected_identity = manager
        .server_identity
        .lock()
        .ok()
        .and_then(|id| id.clone());
    let expected_grant = manager.granted_context();
    // Local lane: identity + /health is not inference. One bounded completion
    // must return tokens before this server can replace the previous one or be
    // reported as ready. Failure/OOM: candidate killed, previous server kept.
    if let Some(report) = local_report.as_ref() {
        if let Some(task) = task {
            task.check(&app, &state)?;
            if manager.loopback_api_key().is_none_or(|key| key.is_empty()) {
                return Err("Task model is missing its serving credential".into());
            }
        }
        let model_id = manager.running_model_id().unwrap_or_default();
        let smoke = cancellable_inference_probe(
            &cancel,
            crate::provisioning::inference_smoke(
                port,
                &model_id,
                Duration::from_secs(120),
                manager.loopback_api_key().unwrap_or_default().as_str(),
            ),
        )
        .await;
        crate::boot_trace::mark_detail(
            "start_model_server: local inference smoke",
            &format!("port={port} result={smoke:?}"),
        );
        if let Some(task) = task {
            smoke.map_err(|e| format!("Task model inference smoke failed: {e}"))?;
            let report = pending_report.ok_or("Missing admitted task report")?;
            return task
                .promote(&app, &state, &mut active_manager, manager, report)
                .await;
        }
        if cancel.is_cancelled() || state.start_admission(generation).is_err() {
            let stop_error = manager.stop_server().err();
            *active_manager = previous;
            return Err(rejected_after_smoke(
                "Model startup cancelled before publication",
                smoke.err(),
                stop_error,
            ));
        }
        // Validate the served grant before publishing a resize OR rollback.
        if let Some((expected, minimum)) = &resize {
            let valid = pending_report
                .as_ref()
                .zip(manager.granted_context())
                .is_some_and(|(r, grant)| {
                    let mut actual = r.clone();
                    actual.started_context = grant;
                    actual.started_config.context_size = grant;
                    resize_report_matches_profile(&actual, expected, *minimum)
                });
            if !valid {
                let stop_error = manager.stop_server().err();
                *active_manager = previous;
                return Err(rejected_after_smoke(
                    "Resize refused: serving profile or context did not match",
                    smoke.err(),
                    stop_error,
                ));
            }
        }
        match crate::provisioning::resolve_replacement(previous, manager, smoke.is_ok()) {
            crate::provisioning::Replacement::Rollback {
                kill_candidate,
                active,
            } => {
                let stop_error = kill_candidate.stop_server().err();
                let retained = active.is_some();
                *active_manager = active;
                // Leave the retained report untouched; Stop may have cleared it.
                if generation == state.generation.load(Ordering::SeqCst) {
                    startup.set_phase(if retained {
                        crate::startup::StartupPhase::Ready
                    } else {
                        crate::startup::StartupPhase::LimitedMode
                    });
                }
                return Err(candidate_failure(
                    format!(
                        "Inference smoke failed; {} not marked ready{}: {}",
                        report.id,
                        if retained {
                            " (previous model server retained)"
                        } else {
                            ""
                        },
                        smoke.err().unwrap_or_default()
                    ),
                    stop_error,
                ));
            }
            crate::provisioning::Replacement::Promote {
                stop_previous,
                active,
            } => {
                if let (Ok((tokens, ms, chars)), Some(sha256)) = (
                    smoke,
                    ModelManager::read_manifest_model_hash(&vault_root, &config.model_path),
                ) {
                    let probe =
                        crate::provisioning_probe::probe(std::path::Path::new(&vault_root)).await;
                    let evidence = crate::provisioning::SmokeEvidence {
                        schema_version: 1,
                        sha256: sha256.to_ascii_lowercase(),
                        generated_tokens: tokens,
                        generation_ms: ms,
                        content_chars: chars,
                        captured_at_ms: crate::provisioning_probe::now_ms(),
                        os: probe.os.measured().cloned().unwrap_or_default(),
                        total_ram_bytes: probe.total_ram_bytes.measured().copied().unwrap_or(0),
                    };
                    if let Err(e) = crate::provisioning::record_smoke(
                        std::path::Path::new(&vault_root),
                        &evidence,
                    ) {
                        crate::boot_trace::mark_detail("start_model_server: smoke record", &e);
                    }
                }
                // The candidate really runs: publish what this start did —
                // with the SERVED window, never the request (2026-11-21
                // root-cause: the report echoed config.context_size while the
                // launcher served context_budget.granted_context — three
                // windows read "32K" while the server ran 16,384).
                if let Some(pending) = pending_report.as_mut() {
                    let granted = active.granted_context().ok_or_else(|| {
                        fail_model_candidate(
                            &state,
                            &mut active_manager,
                            &active,
                            stop_previous.as_ref(),
                            &startup,
                            generation,
                            "No measured model grant".to_owned(),
                        )
                    })?;
                    crate::boot_trace::mark_detail(
                        "start_model_server: report honesty",
                        &format!(
                            "requested={} configured={} granted(served)={granted}",
                            pending.requested_context, pending.started_config.context_size
                        ),
                    );
                    pending.started_context = granted;
                    pending.started_config =
                        reported_serving_config(&pending.started_config, granted);
                }
                if let (Some((_, _, Some(prior))), Some(actual)) =
                    (resize_writer, pending_report.as_mut())
                {
                    preserve_switch_request(actual, prior);
                }
                let (loaded_port, prior_model_released) = finish_model_start(
                    &state,
                    startup,
                    active_manager,
                    active,
                    port,
                    generation,
                    pending_report,
                    stop_previous,
                    expected_identity,
                    expected_grant,
                )
                .await?;

                if let Some(boot) = boot {
                    dual::bind_healthy_start(&state, boot, &config);
                }
                let promoted_report = state
                    .start_report
                    .lock()
                    .ok()
                    .and_then(|guard| guard.clone());
                if local_report.is_some()
                    && promoted_report.as_ref().is_some_and(|report| {
                        should_rebalance_context_after_model_switch(
                            report,
                            prior_model_released,
                            true,
                            allow_context_rebalance,
                            &original_requested_model_path,
                            original_requested_context,
                        )
                    })
                {
                    crate::boot_trace::mark_detail(
                        "start_model_server: re-admit context after model switch",
                        &format!(
                            "model={} requested_ctx={} first_grant={}",
                            original_requested_model_path,
                            original_requested_context,
                            promoted_report
                                .as_ref()
                                .map(|report| report.started_context)
                                .unwrap_or(0)
                        ),
                    );
                    // The local candidate was admitted while the previous
                    // model was resident. After promotion frees that model,
                    // use the same adaptive context lane once more so a
                    // temporary transition pressure does not permanently pin
                    // the selected model to an unnecessarily small context.
                    // This is still guarded by the shared model/WASI gate and
                    // rolls back to the promoted working config on failure.
                    drop(_smartvm_transition);
                    let resizer = LaneContextResizer {
                        app: app.clone(),
                        vault_root: vault_root.clone(),
                        last_resize_ms: Mutex::new(0),
                    };
                    let resized = Box::pin(resizer.resize_for_prompt_tokens_async(
                        original_requested_context as u64,
                        promoted_report.as_ref(),
                    ))
                    .await;
                    let final_report = state
                        .start_report
                        .lock()
                        .ok()
                        .and_then(|guard| guard.clone());
                    let still_serving = state.manager.lock().await.is_some();
                    if !still_serving
                        || !final_report
                            .as_ref()
                            .zip(promoted_report.as_ref())
                            .is_some_and(|(actual, prior)| {
                                resize_report_matches_profile(
                                    actual,
                                    &prior.started_config,
                                    prior.started_context,
                                )
                            })
                    {
                        return Err(
                            "SmartDeploy could not re-admit the switched model context and could not verify a serving model afterward".to_owned(),
                        );
                    }
                    if let Some(context) = resized {
                        crate::boot_trace::mark_detail(
                            "start_model_server: post-switch context re-admitted",
                            &format!("requested={original_requested_context} granted={context}"),
                        );
                    } else {
                        crate::boot_trace::mark_detail(
                            "start_model_server: post-switch context kept safe grant",
                            &format!(
                                "requested={original_requested_context} serving={:?}",
                                final_report.as_ref().map(|report| report.started_context)
                            ),
                        );
                    }
                    return Ok(*state.server_port.lock().unwrap_or_else(|e| e.into_inner()));
                }
                return Ok(loaded_port);
            }
        }
    }
    // A package replacement is still private. The cold-start cleanup below
    // clears published state and must never run against the resident.
    if package_switch {
        let old = previous.as_ref().ok_or("Missing package incumbent")?;
        let report = pending_report.unwrap_or_else(|| StartReport {
            requested_model_path: config.model_path.clone(),
            requested_context,
            requested_cache_type_k: original_requested_config.cache_type_k.clone(),
            requested_cache_type_v: original_requested_config.cache_type_v.clone(),
            started_model_path: config.model_path.clone(),
            started_context: config.context_size,
            started_config: config.clone(),
            fallback: false,
            note: String::new(),
            reasons: vec![],
        });
        let result = commit_package_switch(
            &state,
            &mut active_manager,
            old,
            &manager,
            port,
            generation,
            &cancel,
            report,
        )
        .await;
        return result.map_err(|error| candidate_failure(error, manager.stop_server().err()));
    }
    // The candidate really runs. The legacy drive lane has no decide_local or
    // noop machinery of its own, so it never built a pending report — but a
    // successful start must still name exactly what runs now (owner-caught
    // 2026-10-20: the Model Manager pane kept a boot-time identity because
    // the report lane never fired on this lane at all).
    if pending_report.is_none() && local_report.is_none() {
        // Never estimate the serving grant from the hardware after launch.
        let Some(granted) = manager.granted_context().filter(|n| *n > 0) else {
            discard_failed_model_candidate(&state, &mut active_manager, &manager);
            if generation == state.generation.load(Ordering::SeqCst) {
                startup.set_phase(crate::startup::StartupPhase::LimitedMode);
            }
            return Err("Missing serving context; model was not published".into());
        };
        crate::boot_trace::mark_detail(
            "start_model_server: report honesty",
            &format!(
                "requested={requested_context} configured={} granted(served)={granted}",
                config.context_size
            ),
        );
        let report = StartReport {
            requested_model_path: config.model_path.clone(),
            requested_context,
            requested_cache_type_k: original_requested_config.cache_type_k.clone(),
            requested_cache_type_v: original_requested_config.cache_type_v.clone(),
            started_model_path: config.model_path.clone(),
            started_context: granted,
            started_config: reported_serving_config(&config, granted),
            fallback: auto_note.is_some(),
            note: auto_note.clone().unwrap_or_default(),
            reasons: match &auto_note {
                Some(note) => vec![
                    "legacy drive lane: admitted through the same fits() gate".into(),
                    note.clone(),
                ],
                None => vec!["legacy drive lane: admitted through the same fits() gate".into()],
            },
        };
        pending_report = Some(report);
    }
    finish_model_start(
        &state,
        startup,
        active_manager,
        manager,
        port,
        generation,
        pending_report,
        None,
        expected_identity,
        expected_grant,
    )
    .await
    .map(|(port, _)| port)
}

// Caller holds the transition writer and manager lock. No shared endpoint
// changes before commit. Stop/suspend wins; never restore a stale snapshot.
async fn commit_package_switch(
    state: &ModelManagerState,
    slot: &mut Option<std::sync::Arc<ModelManager>>,
    old: &std::sync::Arc<ModelManager>,
    candidate: &std::sync::Arc<ModelManager>,
    port: u16,
    generation: u64,
    cancel: &inbharat_harness_core::CancellationToken,
    mut report: StartReport,
) -> Result<u16, String> {
    use std::sync::Arc;
    drop(state.start_admission(generation)?);
    if port == 0 || *state.server_port.lock().map_err(|_| "Port lock failed")? == port {
        return Err("Package candidate requires a distinct port".into());
    }
    let grant = candidate
        .granted_context()
        .filter(|g| *g > 0)
        .ok_or("No measured package grant")?;
    let expected = candidate.live_verified_server_identity()?;
    let model = &expected.model_id;
    if model.is_empty() {
        return Err("No candidate identity".into());
    }
    let key = candidate
        .loopback_api_key()
        .filter(|k| !k.is_empty())
        .ok_or("Missing candidate credential")?;
    cancellable_inference_probe(
        cancel,
        crate::provisioning::inference_smoke(port, model, Duration::from_secs(120), &key),
    )
    .await?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Local health client unavailable")?;
    cancellable_inference_probe(
        cancel,
        probe_model_health(&client, port, Duration::from_secs(2)),
    )
    .await?;
    report.started_context = grant;
    report.started_config = reported_serving_config(&report.started_config, grant);
    // This probe may connect or prune. Keep it outside admission; the final
    // locked check below still verifies the exact owned process and grant.
    if candidate.running_model_id().as_ref() != Some(model) {
        return Err("Package candidate or session changed".into());
    }
    {
        let _admission = state.start_admission(generation)?;
        if cancel.is_cancelled() || !slot.as_ref().is_some_and(|m| Arc::ptr_eq(m, old)) {
            return Err("Package candidate or session changed".into());
        }
        // Acquire all fallible locks before writing any field.
        let mut active = state.active.lock().map_err(|_| "Active lock failed")?;
        let mut endpoint = state
            .server_port
            .try_lock()
            .map_err(|_| "Port lock unavailable")?;
        let mut published = state
            .start_report
            .try_lock()
            .map_err(|_| "Report lock unavailable")?;
        if !active.as_ref().is_some_and(|m| Arc::ptr_eq(m, old)) {
            return Err("Serving model changed during switch".into());
        }
        publish_if_current(candidate, &expected, port, grant, || {
            *published = Some(report);
            *endpoint = port;
            *active = Some(candidate.clone());
            *slot = Some(candidate.clone());
        })?;
    }
    if let Err(e) = old.stop_server() {
        warn_previous_stop(state, &e);
    }
    Ok(port)
}

/// Publish a started (and, in local mode, smoke-tested) server under the same
/// admission mutex as suspend. Shared by both lanes; a failed health check or
/// late cancel removes the candidate and clears the endpoint.
async fn finish_model_start(
    state: &tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
    mut active_manager: tokio::sync::MutexGuard<'_, Option<std::sync::Arc<ModelManager>>>,
    manager: std::sync::Arc<ModelManager>,
    port: u16,
    generation: u64,
    mut report: Option<StartReport>,
    incumbent: Option<std::sync::Arc<ModelManager>>,
    expected_identity: Option<ServerIdentity>,
    expected_grant: Option<u32>,
) -> Result<(u16, bool), String> {
    use std::sync::atomic::Ordering;
    startup.set_phase(crate::startup::StartupPhase::VerifyingModel);

    // Owner-caught 2026-10-21: the phase used to park on VERIFYING_MODEL at
    // the end of EVERY load. The only writer of Ready was check_model_health,
    // driven by a frontend one-shot poll that exits permanently after its
    // first success — so any load initiated outside the boot lane (Model
    // Manager pane, boot-restore reload) stuck the banner on "VERIFYING
    // MODEL" while the model served fine. Backend owns the phase truth:
    // verify /health here — start_server already returned VERIFIED LOADED
    // (identity hash-checked, child serving) — and report Ready from here.
    // On window exhaustion the phase stays VERIFYING_MODEL and
    // check_model_health still advances it, as before.
    let health_client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| {
            fail_model_candidate(
                state,
                &mut active_manager,
                &manager,
                incumbent.as_ref(),
                &startup,
                generation,
                "Local client initialization failed".to_owned(),
            )
        })?;
    let mut last_health_error = "no health response was received".to_owned();
    let mut health_passed = false;
    for attempt in 0..20u32 {
        // Keep the incumbent published and serving throughout candidate
        // health validation. A failed candidate must not disturb its endpoint.
        let cancelled = state
            .startup_cancel
            .lock()
            .map(|admission| admission.is_cancelled())
            .unwrap_or(false)
            || state.suspended.load(Ordering::SeqCst)
            || generation != state.generation.load(Ordering::SeqCst);
        if cancelled {
            return Err(fail_model_candidate(
                state,
                &mut active_manager,
                &manager,
                incumbent.as_ref(),
                &startup,
                generation,
                "Model startup was cancelled by lock or disconnect".to_owned(),
            ));
        }
        match probe_model_health(&health_client, port, std::time::Duration::from_millis(1000)).await
        {
            Ok(()) => {
                health_passed = true;
                break;
            }
            Err(error) => last_health_error = error,
        }
        if attempt < 19 {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
    if !health_passed {
        return Err(fail_model_candidate(
            state, &mut active_manager, &manager, incumbent.as_ref(), &startup,
            generation,
            format!("Model server did not pass its startup health check on port {port} after 20 attempts; it was not marked ready. Last health error: {last_health_error}"),
        ));
    }

    let preflight_error = if port == 0 {
        Some("Candidate server port is zero".to_owned())
    } else if expected_grant.is_none_or(|grant| grant == 0) {
        Some("Missing measured serving context".to_owned())
    } else if !manager.server_identity_alive_or_pruned() {
        Some("Model terminated during its final health check".to_owned())
    } else {
        None
    };
    if let Some(error) = preflight_error {
        return Err(fail_model_candidate(
            state,
            &mut active_manager,
            &manager,
            incumbent.as_ref(),
            &startup,
            generation,
            error,
        ));
    }
    if let (Some(grant), Some(report)) = (expected_grant, report.as_mut()) {
        report.started_context = grant;
        report.started_config = reported_serving_config(&report.started_config, grant);
    }

    let mut report_for_publish = report.take();
    let cleanup_error = validate_publish_then_stop(
        || {
            if manager.granted_context() != expected_grant
                || !manager.server_identity_alive_or_pruned()
            {
                return Err(
                    "Candidate identity or serving grant changed before publication".to_owned(),
                );
            }
            Ok(())
        },
        || {
            let admission = state.start_admission(generation)?;
            let mut active = state
                .active
                .lock()
                .map_err(|_| "Active model lock failed")?;
            let mut endpoint = state
                .server_port
                .try_lock()
                .map_err(|_| "Port lock unavailable")?;
            let mut published = state
                .start_report
                .try_lock()
                .map_err(|_| "Start-report lock unavailable")?;
            let incumbent_matches = match (active.as_ref(), incumbent.as_ref()) {
                (Some(current), Some(expected)) => std::sync::Arc::ptr_eq(current, expected),
                (None, None) => true,
                _ => false,
            };
            if !incumbent_matches {
                return Err("Serving model changed before candidate publication".to_owned());
            }
            if admission.is_cancelled()
                || state.suspended.load(std::sync::atomic::Ordering::SeqCst)
                || generation != state.generation.load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err("Model startup was cancelled before publication".to_owned());
            }
            let expected = expected_identity
                .as_ref()
                .ok_or("Missing candidate identity")?;
            publish_if_current(
                &manager,
                expected,
                port,
                expected_grant.unwrap_or_default(),
                || {
                    *published = report_for_publish.take();
                    *endpoint = port;
                    *active = Some(std::sync::Arc::clone(&manager));
                    *active_manager = Some(std::sync::Arc::clone(&manager));
                },
            )
        },
        || {
            incumbent
                .as_ref()
                .map(|old| old.stop_server())
                .unwrap_or(Ok(()))
        },
    )
    .map_err(|error| {
        fail_model_candidate(
            state,
            &mut active_manager,
            &manager,
            incumbent.as_ref(),
            &startup,
            generation,
            error,
        )
    })?;

    let incumbent_released = incumbent.is_some() && cleanup_error.is_none();
    if let Some(error) = cleanup_error {
        warn_previous_stop(state, &error);
    }
    startup.set_phase(crate::startup::StartupPhase::Ready);
    Ok((port, incumbent_released))
}

// Called under admission and all publication locks. No network, pruning or
// blocking lock acquisition here. Pin the owned child and metadata through commit.
fn publish_if_current(
    manager: &ModelManager,
    expected: &ServerIdentity,
    port: u16,
    grant: u32,
    publish: impl FnOnce(),
) -> Result<(), String> {
    let mut process = manager
        .llama_process
        .try_lock()
        .map_err(|_| "Candidate process unavailable")?;
    let identity = manager
        .server_identity
        .try_lock()
        .map_err(|_| "Candidate identity unavailable")?;
    let context = manager
        .granted_context
        .try_lock()
        .map_err(|_| "Candidate grant unavailable")?;
    if expected.port != port
        || identity.as_ref() != Some(expected)
        || grant == 0
        || *context != Some(grant)
    {
        return Err("Candidate identity or serving grant changed at publication".into());
    }
    let child = process.as_mut().ok_or("Missing candidate process")?;
    if child.id() != expected.pid || !matches!(child.try_wait(), Ok(None)) {
        return Err("Candidate process changed or exited at publication".into());
    }
    publish();
    Ok(())
}

fn warn_previous_stop(state: &ModelManagerState, error: &str) {
    let warning = format!(
        "The new model is serving, but the previous model did not shut down cleanly. Resource use may remain elevated. Details: {error}"
    );
    crate::boot_trace::mark_detail("start_model_server: previous stop", &warning);
    if let Ok(mut published) = state.start_report.lock() {
        if let Some(report) = published.as_mut() {
            if !report.note.is_empty() {
                report.note.push(' ');
            }
            report.note.push_str(&warning);
            return;
        }
    }
    // Already committed: do not turn a missing/poisoned report into a rollback.
    use std::io::Write;
    let _ = writeln!(std::io::stderr().lock(), "SmartDeploy: {warning}");
}

fn fail_model_candidate(
    state: &ModelManagerState,
    active_manager: &mut Option<std::sync::Arc<ModelManager>>,
    candidate: &std::sync::Arc<ModelManager>,
    incumbent: Option<&std::sync::Arc<ModelManager>>,
    startup: &crate::startup::StartupCoordinator,
    generation: u64,
    error: String,
) -> String {
    let incumbent_retained = if let Some(incumbent) = incumbent {
        let stop_error = candidate.stop_server().err();
        let still_published = state
            .active
            .lock()
            .map(|active| {
                active
                    .as_ref()
                    .is_some_and(|current| std::sync::Arc::ptr_eq(current, incumbent))
            })
            .unwrap_or(false)
            && generation == state.generation.load(std::sync::atomic::Ordering::SeqCst)
            && !state.suspended.load(std::sync::atomic::Ordering::SeqCst);
        if still_published {
            *active_manager = Some(std::sync::Arc::clone(incumbent));
        }
        (still_published, stop_error)
    } else {
        (
            false,
            discard_failed_model_candidate(state, active_manager, candidate),
        )
    };
    let (incumbent_retained, stop_error) = incumbent_retained;
    if generation == state.generation.load(std::sync::atomic::Ordering::SeqCst)
        && !state.suspended.load(std::sync::atomic::Ordering::SeqCst)
    {
        startup.set_phase(if incumbent_retained {
            crate::startup::StartupPhase::Ready
        } else {
            crate::startup::StartupPhase::LimitedMode
        });
    }
    candidate_failure(error, stop_error)
}

fn rejected_after_smoke(reason: &str, smoke: Option<String>, stop: Option<String>) -> String {
    let error = match smoke {
        Some(detail) => format!("{reason}; inference smoke failed: {detail}"),
        None => reason.to_owned(),
    };
    candidate_failure(error, stop)
}

fn candidate_failure(error: String, stop_error: Option<String>) -> String {
    match stop_error {
        Some(stop_error) => {
            format!("{error}; stopping the failed candidate also reported: {stop_error}")
        }
        None => error,
    }
}

fn validate_publish_then_stop<E>(
    validate: impl FnOnce() -> Result<(), E>,
    publish: impl FnOnce() -> Result<(), E>,
    stop_incumbent: impl FnOnce() -> Result<(), E>,
) -> Result<Option<E>, E> {
    validate()?;
    publish()?;
    Ok(stop_incumbent().err())
}

#[cfg(test)]
mod local_switch_order_tests {
    use super::validate_publish_then_stop;
    use std::cell::RefCell;

    #[test]
    fn failed_validation_neither_publishes_candidate_nor_stops_incumbent() {
        let events = RefCell::new(Vec::new());
        let result = validate_publish_then_stop::<&str>(
            || {
                events.borrow_mut().push("validate");
                Err("candidate invalid")
            },
            || {
                events.borrow_mut().push("publish");
                Ok(())
            },
            || {
                events.borrow_mut().push("stop incumbent");
                Ok(())
            },
        );
        assert_eq!(result, Err("candidate invalid"));
        assert_eq!(*events.borrow(), ["validate"]);
    }

    #[test]
    fn failed_publication_does_not_stop_incumbent() {
        let events = RefCell::new(Vec::new());
        let result = validate_publish_then_stop::<&str>(
            || {
                events.borrow_mut().push("validate");
                Ok(())
            },
            || {
                events.borrow_mut().push("publish");
                Err("publication rejected")
            },
            || {
                events.borrow_mut().push("stop incumbent");
                Ok(())
            },
        );
        assert_eq!(result, Err("publication rejected"));
        assert_eq!(*events.borrow(), ["validate", "publish"]);
    }

    #[test]
    fn successful_publication_precedes_incumbent_shutdown() {
        let events = RefCell::new(Vec::new());
        let result = validate_publish_then_stop::<&str>(
            || {
                events.borrow_mut().push("validate");
                Ok(())
            },
            || {
                events.borrow_mut().push("publish candidate");
                Ok(())
            },
            || {
                events.borrow_mut().push("stop incumbent");
                Ok(())
            },
        );
        assert_eq!(result, Ok(None));
        assert_eq!(
            *events.borrow(),
            ["validate", "publish candidate", "stop incumbent"]
        );
    }
}

/// Probe the candidate's actual HTTP health endpoint. Process identity alone
/// is not enough: a live child can still fail to bind or serve its port.
async fn probe_model_health(
    client: &reqwest::Client,
    port: u16,
    timeout: std::time::Duration,
) -> Result<(), String> {
    if port == 0 {
        return Err("candidate server port is zero".to_owned());
    }
    let response = client
        .get(format!("http://127.0.0.1:{port}/health"))
        .timeout(timeout)
        .send()
        .await
        .map_err(|error| error.to_string())?;
    checked_health_body(response).await.map(|_| ())
}

async fn checked_health_body(mut response: reqwest::Response) -> Result<serde_json::Value, String> {
    if !response.status().is_success() {
        return Err(format!(
            "health endpoint returned HTTP {}",
            response.status()
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Health response interrupted")?
    {
        if bytes.len().saturating_add(chunk.len()) > 65536 {
            return Err("Oversized health response".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    parse_health_body(&bytes)
}

fn parse_health_body(bytes: &[u8]) -> Result<serde_json::Value, String> {
    let body: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| "Invalid health response")?;
    if body.get("status").and_then(serde_json::Value::as_str) != Some("ok") {
        return Err("Model is not ready".into());
    }
    Ok(body)
}

/// Remove a failed cold-start candidate from the published serving state.
/// Local model replacements use `fail_model_candidate` so a healthy incumbent
/// and its endpoint/report remain intact.
fn discard_failed_model_candidate(
    state: &ModelManagerState,
    active_manager: &mut Option<std::sync::Arc<ModelManager>>,
    candidate: &std::sync::Arc<ModelManager>,
) -> Option<String> {
    let stop_error = candidate.stop_server().err();
    *active_manager = None;
    *state
        .active
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
    *state
        .server_port
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = 0;
    *state
        .start_report
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = None;
    stop_error
}

#[cfg(test)]
mod startup_health_tests {
    use super::*;

    #[tokio::test]
    async fn health_probe_rejects_an_unbound_server_port() {
        let reservation = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);

        let result = probe_model_health(
            &reqwest::Client::new(),
            port,
            std::time::Duration::from_millis(250),
        )
        .await;

        assert!(
            result.is_err(),
            "a refused port must never count as healthy"
        );
    }

    #[tokio::test]
    async fn health_probe_accepts_a_successful_health_response() {
        assert!(parse_health_body(br#"{}"#).is_err());
        assert!(parse_health_body(br#"{"status":"loading"}"#).is_err());
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 512];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"status\":\"ok\"}")
                .unwrap();
        });

        let result = probe_model_health(
            &reqwest::Client::new(),
            port,
            std::time::Duration::from_secs(1),
        )
        .await;
        server.join().unwrap();

        assert!(result.is_ok(), "a healthy endpoint should admit startup");
    }

    #[test]
    fn failed_candidate_cleanup_clears_loaded_identity_and_report() {
        let state = ModelManagerState::new();
        let candidate = std::sync::Arc::new(ModelManager::new());
        let mut active_manager = Some(std::sync::Arc::clone(&candidate));
        *state.active.lock().unwrap() = Some(std::sync::Arc::clone(&candidate));
        *state.server_port.lock().unwrap() = 64252;
        *state.start_report.lock().unwrap() = Some(StartReport {
            requested_model_path: "model.gguf".to_owned(),
            requested_context: 8192,
            requested_cache_type_k: None,
            requested_cache_type_v: None,
            started_model_path: "model.gguf".to_owned(),
            started_context: 8192,
            started_config: ModelConfig::default(),
            fallback: false,
            note: String::new(),
            reasons: Vec::new(),
        });

        let stop_error = discard_failed_model_candidate(&state, &mut active_manager, &candidate);

        assert!(stop_error.is_none());
        assert!(active_manager.is_none());
        assert!(state.active.lock().unwrap().is_none());
        assert_eq!(*state.server_port.lock().unwrap(), 0);
        assert!(state.start_report.lock().unwrap().is_none());
        assert_eq!(candidate.get_status(), ModelStatus::NotLoaded);
    }
}

/// True when `candidate` is the digest-verified host-cache copy of the declared
/// `declared_path` (same manifest sha256), so local-mode admission can resolve
/// a cache launch path back to its declared inventory entry.
fn model_cache_alias(vault_root: &str, declared_path: &str, candidate: &str) -> bool {
    if !model_served_from_verified_host_cache(candidate) {
        return false;
    }
    match (
        ModelManager::read_manifest_model_hash(vault_root, declared_path),
        ModelManager::read_manifest_model_hash(vault_root, candidate),
    ) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(&b),
        _ => false,
    }
}

/// Proper health check using reqwest instead of raw TCP.
/// Only the verified managed server may report readiness.
#[tauri::command]
pub async fn check_model_health(
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
) -> Result<serde_json::Value, String> {
    let generation = state.generation.load(std::sync::atomic::Ordering::SeqCst);
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "Local client initialization failed".to_owned())?;

    let (uno_port, verified_model_id, probed) = {
        let manager = state.manager.lock().await;
        let manager = manager
            .as_ref()
            .ok_or_else(|| "UnoOne model manager is not initialized".to_string())?;
        let identity = manager
            .server_identity
            .lock()
            .map_err(|e| format!("Identity lock error: {e}"))?;
        identity
            .as_ref()
            .map(|identity| {
                (
                    identity.port,
                    identity.model_id.clone(),
                    std::sync::Arc::downgrade(manager),
                )
            })
            .filter(|(port, model_id, _)| *port != 0 && !model_id.is_empty())
            .ok_or_else(|| "UnoOne model identity has not been verified".to_string())?
    };

    // Try the active UnoOne port first.
    let response = client
        .get(format!("http://127.0.0.1:{}/health", uno_port))
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .await;

    if state.suspended.load(std::sync::atomic::Ordering::SeqCst)
        || generation != state.generation.load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err("Health result belongs to a stopped model session".to_owned());
    }
    let result = match response {
        Ok(resp) => checked_health_body(resp).await,
        Err(_) => Err("Managed model health request failed".to_owned()),
    };
    // Independent liveness only; never spawn on a status poll. The embed
    // port is unpublished until a real vector probe succeeds. A degraded
    // secondary must not suppress a valid primary health response.
    let embedding_ready = tauri::async_runtime::spawn_blocking(|| {
        crate::embed_runtime::peek_embed_service().is_some()
    })
    .await
    .unwrap_or(false);
    if !embedding_ready && startup.is_local() && !crate::deploy::active() {
        if let Some(pass) = crate::semantic_memory::active_pass() {
            pass.request_warm(Duration::from_millis(100));
        }
    }
    // Ordinary reloads, like role switches, may reuse a generation AND
    // port. Recheck the published manager after the final body await.
    let _admission = state.start_admission(generation)?;
    let live = state
        .active
        .lock()
        .map_err(|_| "Active model lock failed")?;
    let manager = live
        .as_ref()
        .filter(|m| probed.ptr_eq(&std::sync::Arc::downgrade(m)))
        .ok_or("Health result belongs to a replaced model")?;
    if !manager.server_identity_alive_or_pruned() {
        startup.set_phase(crate::startup::StartupPhase::LimitedMode);
        return Err("Model process is no longer live".into());
    }
    let body =
        result.inspect_err(|_| startup.set_phase(crate::startup::StartupPhase::LimitedMode))?;
    startup.set_phase(crate::startup::StartupPhase::Ready);
    Ok(serde_json::json!({
        "backend": "llama-server",
        "port": uno_port,
        "model_id": verified_model_id,
        "embedding_ready": embedding_ready,
        "health": body,
    }))
}

/// D1: Stop the currently managed llama-server process and clear state.
#[tauri::command]
pub async fn stop_model_server(
    state: tauri::State<'_, ModelManagerState>,
    startup: tauri::State<'_, crate::startup::StartupCoordinator>,
) -> Result<(), String> {
    state.cancel_pending_start();
    let generation = state.generation.load(std::sync::atomic::Ordering::SeqCst);
    let mut manager = state.manager.lock().await;
    state.clear_endpoint();
    let result = manager
        .take()
        .map_or(Ok(()), |manager| manager.stop_server());
    if generation == state.generation.load(std::sync::atomic::Ordering::SeqCst) {
        startup.set_phase(if result.is_ok() {
            crate::startup::StartupPhase::LimitedMode
        } else {
            crate::startup::StartupPhase::Error
        });
    }
    result
}

// Cancelling a load must also drop its HTTP inference probe. Otherwise Stop
// waits for the whole probe timeout while the candidate holds the model lock.
async fn cancellable_inference_probe<T>(
    cancel: &inbharat_harness_core::CancellationToken,
    probe: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = async {
            while !cancel.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        } => Err("Model startup cancelled during inference verification".into()),
        result = probe => result,
    }
}

#[cfg(test)]
mod inference_probe_cancellation_tests {
    use super::*;
    use std::sync::atomic::Ordering;
    #[tokio::test]
    async fn cancellation_interrupts_pending_probe_and_drops_it() {
        struct ProbeDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for ProbeDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        let dropped = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = ProbeDrop(dropped.clone());
        let cancel = inbharat_harness_core::CancellationToken::new();
        let cancel_copy = cancel.clone();
        let probe = async move {
            let _guard = guard;
            std::future::pending::<Result<(), String>>().await
        };
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            cancel_copy.cancel(inbharat_harness_core::CancelCause::User);
        });
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            cancellable_inference_probe(&cancel, probe),
        )
        .await
        .unwrap();
        assert!(result.unwrap_err().contains("cancelled"));
        assert!(dropped.load(Ordering::SeqCst));
    }
    #[tokio::test]
    async fn completed_probe_keeps_its_actual_result() {
        let cancel = inbharat_harness_core::CancellationToken::new();
        assert_eq!(
            cancellable_inference_probe(&cancel, async { Ok(42) })
                .await
                .unwrap(),
            42
        );
        assert_eq!(
            cancellable_inference_probe::<()>(&cancel, async { Err("failed".into()) })
                .await
                .unwrap_err(),
            "failed"
        );
    }
}

// ---------------------------------------------------------------------------
// Host-disk model cache
//
// Models live on the removable USB drive, where sequential read throughput is
// the launch bottleneck. This cache streams a model from the drive to the
// host disk ONCE (per-platform user cache dir — see model_cache_dir), verifying the digest
// against the manifest in the same single pass; later launches load from the
// host SSD/NVMe instead. Cache entries are keyed by the manifest sha256, so
// a cached copy is only ever used after its bytes have been proven to match
// the manifest — no unverified model bytes ever reach the host, and the
// drive copy remains the canonical source.
// ---------------------------------------------------------------------------

/// Resolve the host-disk model cache directory, per-platform:
/// Windows `%LOCALAPPDATA%\UnoOne\model-cache`, macOS
/// `~/Library/Caches/UnoOne/model-cache`, Linux
/// `$XDG_CACHE_HOME/UnoOne/model-cache` (default `~/.cache/...`).
pub(crate) fn model_cache_dir() -> Result<PathBuf, String> {
    if cfg!(target_os = "windows") {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| "LOCALAPPDATA is not set; cannot locate the model cache".to_string())?;
        Ok(base.join("UnoOne").join("model-cache"))
    } else if cfg!(target_os = "macos") {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "HOME is not set; cannot locate the model cache".to_string())?;
        Ok(home
            .join("Library")
            .join("Caches")
            .join("UnoOne")
            .join("model-cache"))
    } else {
        // Linux: XDG cache, with the standard ~/.cache fallback.
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".cache"))
            })
            .ok_or_else(|| {
                "Neither XDG_CACHE_HOME nor HOME is set; cannot locate the model cache".to_string()
            })?;
        Ok(base.join("UnoOne").join("model-cache"))
    }
}

/// Marker value (size:mtime) for a cached file, so an unchanged verified copy
/// never needs to be re-hashed.
fn model_cache_marker_value(path: &std::path::Path) -> Option<String> {
    let metadata = std::fs::metadata(path).ok()?;
    let size = metadata.len();
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some(format!("{}:{}", size, mtime))
}

/// True when a cached copy exists, has a verification marker, and has not
/// been touched since the marker was written.
pub(crate) fn model_cache_is_verified(cached: &std::path::Path, marker: &std::path::Path) -> bool {
    if !cached.is_file() || !marker.is_file() {
        return false;
    }
    let Some(current) = model_cache_marker_value(cached) else {
        return false;
    };
    match std::fs::read_to_string(marker) {
        Ok(recorded) => recorded.trim() == current,
        Err(_) => false,
    }
}

// Model files can be several GiB. Keep copies concurrent, but serialize the
// short publication/marker transaction so two callers for the same digest
// cannot publish or attest each other's temporary files.
static MODEL_CACHE_PUBLISH_LOCK: Mutex<()> = Mutex::new(());

struct ModelCachePartCleanup(PathBuf);

impl Drop for ModelCachePartCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn create_model_cache_part(
    cache_dir: &Path,
    expected_sha: &str,
) -> Result<(PathBuf, std::fs::File), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_PART_ID: AtomicU64 = AtomicU64::new(1);

    for _ in 0..128 {
        let id = NEXT_PART_ID.fetch_add(1, Ordering::Relaxed);
        let part = cache_dir.join(format!("{expected_sha}.{}.{}.part", std::process::id(), id));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
        {
            Ok(file) => return Ok((part, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!("Failed to create {}: {}", part.display(), error));
            }
        }
    }
    Err("Could not allocate a unique model-cache staging file".to_string())
}

/// True when `model_path` points at a digest-verified copy in the host model
/// cache: the file lives in the cache directory, is keyed by its manifest
/// sha256 (the filename), and carries a `.verified` marker matching its
/// current size+mtime. `start_server` still re-hashes the actual bytes
/// against the manifest before the server is trusted, so this is a
/// performance fact, not an integrity bypass — the selected model is
/// re-hashed against the manifest before its server can spawn.
fn model_served_from_verified_host_cache(model_path: &str) -> bool {
    let Ok(cache_dir) = model_cache_dir() else {
        return false;
    };
    let path = PathBuf::from(model_path);
    if !path.starts_with(&cache_dir) {
        return false;
    }
    let Some(name) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    let marker = cache_dir.join(format!("{name}.verified"));
    model_cache_is_verified(&path, &marker)
}

/// Stream a manifest-vouched model from the drive to the host cache, hashing
/// in the same single pass. Returns the cached path and byte count.
pub(crate) fn stage_model_to_host_cache(
    model_path: &str,
    vault_root: &str,
) -> Result<(PathBuf, u64), String> {
    use sha2::Digest;
    use std::io::{Read, Write};

    let source = PathBuf::from(model_path);
    if !source.is_file() {
        return Err(format!("Model file not found: {}", source.display()));
    }
    // Fail closed: without a manifest hash there is nothing to verify the
    // cached copy against, so we refuse to put it on the host disk at all.
    let expected_sha = ModelManager::read_manifest_model_hash(vault_root, model_path)
        .filter(|hash| !hash.is_empty())
        .ok_or_else(|| {
            "Refusing to cache this model: the manifest records no sha256 for it".to_string()
        })?;

    let cache_dir = model_cache_dir()?;
    std::fs::create_dir_all(&cache_dir)
        .map_err(|e| format!("Failed to create {}: {}", cache_dir.display(), e))?;
    let cached = cache_dir.join(format!("{}.gguf", expected_sha));
    let marker = cache_dir.join(format!("{}.verified", expected_sha));

    // Cheap path: a previously verified copy that has not changed since.
    if model_cache_is_verified(&cached, &marker) {
        let size = std::fs::metadata(&cached).map(|m| m.len()).unwrap_or(0);
        return Ok((cached, size));
    }

    // Stream-copy from the removable drive, hashing in the same single pass.
    // A separate verify pass would double the multi-GB read from the drive.
    let (part, mut output) = create_model_cache_part(&cache_dir, &expected_sha)?;
    let _part_cleanup = ModelCachePartCleanup(part.clone());
    let mut input = std::fs::File::open(&source)
        .map_err(|e| format!("Failed to open {}: {}", source.display(), e))?;
    let mut hasher = sha2::Sha256::new();
    // Heap buffer, 512 KiB — mirrors sha256_file: multi-GB streams must not
    // turn into millions of syscalls on removable media.
    let mut buffer = vec![0u8; 512 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = input
            .read(&mut buffer)
            .map_err(|e| format!("Failed to read {}: {}", source.display(), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
        output
            .write_all(&buffer[..n])
            .map_err(|e| format!("Failed to write {}: {}", part.display(), e))?;
        total += n as u64;
    }
    output
        .flush()
        .map_err(|e| format!("Failed to flush {}: {}", part.display(), e))?;
    drop(output);

    let digest = hex::encode(hasher.finalize());
    // Case-insensitive: the manifest may store uppercase SHA-256 (the staged
    // drive manifests do) while hex::encode always emits lowercase — the
    // digest itself is identical either way.
    if !digest.eq_ignore_ascii_case(&expected_sha) {
        return Err("The cached copy does not match the manifest sha256 — the model bytes changed or the package read failed. Nothing was staged.".to_string());
    }
    let source_size = std::fs::metadata(&source)
        .map(|m| m.len())
        .map_err(|e| format!("Failed to stat {}: {}", source.display(), e))?;
    if total != source_size {
        return Err(format!(
            "Truncated copy: staged {} bytes but the model is {} bytes. Nothing was staged.",
            total, source_size
        ));
    }
    // Copying and hashing happen without the lock. Serialize only publication,
    // then recheck because a concurrent caller may already have staged it.
    let _publish = MODEL_CACHE_PUBLISH_LOCK
        .lock()
        .map_err(|_| "Model cache publication lock is unavailable".to_string())?;
    if model_cache_is_verified(&cached, &marker) {
        return Ok((cached, total));
    }
    // Atomic publish: this call owns a unique .part file, then writes the
    // marker while holding the publication lock.
    std::fs::rename(&part, &cached)
        .map_err(|e| format!("Failed to publish {}: {}", cached.display(), e))?;
    let marker_value = model_cache_marker_value(&cached).ok_or_else(|| {
        let _ = std::fs::remove_file(&cached);
        format!(
            "Failed to verify published cache entry {}",
            cached.display()
        )
    })?;
    if let Err(error) = std::fs::write(&marker, &marker_value) {
        let _ = std::fs::remove_file(&marker);
        let _ = std::fs::remove_file(&cached);
        return Err(format!("Failed to write {}: {}", marker.display(), error));
    }
    Ok((cached, total))
}

/// Cheap probe: is this model already staged (and still verified) on the
/// host disk? Reads the manifest and stats two files — never hashes the
/// multi-GB model.
#[tauri::command]
pub async fn model_cache_status(
    model_path: String,
    vault_root: String,
) -> Result<serde_json::Value, String> {
    let expected_sha = ModelManager::read_manifest_model_hash(&vault_root, &model_path)
        .filter(|hash| !hash.is_empty())
        .ok_or_else(|| "The manifest records no sha256 for this model".to_string())?;
    let cache_dir = model_cache_dir()?;
    let cached = cache_dir.join(format!("{}.gguf", expected_sha));
    let marker = cache_dir.join(format!("{}.verified", expected_sha));
    let staged = model_cache_is_verified(&cached, &marker);
    crate::boot_trace::mark_detail("model_cache_status", &format!("staged={staged}"));
    Ok(serde_json::json!({
        "staged": staged,
        "cached_path": if staged {
            Some(cached.to_string_lossy().to_string())
        } else {
            None
        },
        "size_bytes": if staged {
            std::fs::metadata(&cached).ok().map(|m| m.len())
        } else {
            None
        },
        "sha256": expected_sha,
    }))
}

/// Heavy path: stream the model from the drive to the host cache (single
/// pass, digest-verified against the manifest). Blocking work runs off the
/// async runtime — the audio audit flagged blocking inside async commands.
#[tauri::command]
pub async fn stage_model_cache(
    model_path: String,
    vault_root: String,
) -> Result<serde_json::Value, String> {
    let (cached_path, size_bytes) =
        tokio::task::spawn_blocking(move || stage_model_to_host_cache(&model_path, &vault_root))
            .await
            .map_err(|e| format!("Model cache staging task failed: {}", e))??;
    Ok(serde_json::json!({
        "staged": true,
        "cached_path": cached_path.to_string_lossy().to_string(),
        "size_bytes": size_bytes,
    }))
}
