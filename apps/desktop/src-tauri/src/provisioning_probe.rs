//! Native observations only. A driver utility is NOT a llama backend load test.
use std::{
    path::Path,
    process::Stdio,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::AsyncReadExt;
use unoone_model_admission::*;

/// Available physical RAM in KiB. sys-info's Windows backend hardcodes
/// `avail = 0` and reports the real available bytes in `free` (its
/// `c/windows.c`: `mi.avail = 0; mi.free = ullAvailPhys / 1024`); unix
/// backends fill `avail` from MemAvailable, where `free` excludes
/// reclaimable cache. Select the field that actually means "available"
/// on the running platform; on Windows keep the unix field as a
/// documented fallback should the crate ever report it truthfully.
pub(crate) fn available_ram_kib(memory: &sys_info::MemInfo) -> u64 {
    #[cfg(windows)]
    {
        if memory.avail > 0 {
            memory.avail
        } else {
            memory.free
        }
    }
    #[cfg(not(windows))]
    {
        memory.avail
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

async fn bounded_command(program: &str, args: &[&str]) -> Option<String> {
    let mut command = tokio::process::Command::new(program);
    crate::console_child::hide_console_tokio(&mut command);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?.take(16_385);
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes).await.ok()?;
        if bytes.len() > 16_384 {
            let _ = child.kill().await;
            return None;
        }
        if !child.wait().await.ok()?.success() {
            return None;
        }
        String::from_utf8(bytes).ok()
    })
    .await
    .ok()
    .flatten()
}

pub(crate) fn parse_nvidia(s: &str) -> Option<(String, u64, u64)> {
    // Multi-device capacities cannot be pooled. Display the first detected GPU only.
    let fields: Vec<_> = s.lines().next()?.split(',').map(str::trim).collect();
    if fields.len() != 3
        || fields[0].is_empty()
        || fields[0].len() > 256
        || fields[0].chars().any(char::is_control)
    {
        return None;
    }
    let total = fields[1].parse::<u64>().ok()?.checked_mul(1_048_576)?;
    let available = fields[2].parse::<u64>().ok()?.checked_mul(1_048_576)?;
    if available > total || total == 0 {
        return None;
    }
    Some((fields[0].into(), total, available))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NvidiaTelemetry {
    name: String,
    utilization_percent: Option<u8>,
    memory_used_mib: Option<u64>,
    memory_total_mib: Option<u64>,
    temperature_c: Option<u8>,
}

fn parse_nvidia_telemetry(s: &str) -> Option<NvidiaTelemetry> {
    // `nounits` keeps the command's output simple, but N/A is valid for
    // individual counters on some drivers. Preserve the detected name and
    // report those counters as unavailable instead of converting them to 0.
    let mut fields = s.lines().next()?.splitn(5, ',').map(str::trim);
    let name = fields.next()?.to_owned();
    if name.is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
        return None;
    }
    let parse_number =
        |value: Option<&str>| value.and_then(|value| value.trim().parse::<u64>().ok());
    let utilization_percent = parse_number(fields.next())
        .filter(|value| *value <= 100)
        .map(|value| value as u8);
    let memory_used_mib = parse_number(fields.next());
    let memory_total_mib = parse_number(fields.next()).filter(|value| *value > 0);
    let temperature_c = parse_number(fields.next())
        .filter(|value| *value <= 150)
        .map(|value| value as u8);
    let (memory_used_mib, memory_total_mib) = match (memory_used_mib, memory_total_mib) {
        (Some(used), Some(total)) if used <= total => (Some(used), Some(total)),
        _ => (None, None),
    };
    Some(NvidiaTelemetry {
        name,
        utilization_percent,
        memory_used_mib,
        memory_total_mib,
        temperature_c,
    })
}

/// Fresh bounded NVIDIA telemetry for user-facing system-status questions.
/// This is an observation only; it does not imply the GPU backend is qualified
/// for model inference. Non-NVIDIA or unavailable telemetry remains explicit.
pub async fn live_gpu_status_summary() -> String {
    #[cfg(windows)]
    {
        let telemetry = bounded_command(
            "nvidia-smi",
            &[
                "--query-gpu=name,utilization.gpu,memory.used,memory.total,temperature.gpu",
                "--format=csv,noheader,nounits",
            ],
        )
        .await
        .as_deref()
        .and_then(parse_nvidia_telemetry);
        if let Some(telemetry) = telemetry {
            let utilization = telemetry
                .utilization_percent
                .map(|value| format!("{value}%"))
                .unwrap_or_else(|| "unavailable".to_owned());
            let memory = match (telemetry.memory_used_mib, telemetry.memory_total_mib) {
                (Some(used), Some(total)) => format!(
                    "{:.2} GiB used of {:.2} GiB",
                    used as f64 / 1024.0,
                    total as f64 / 1024.0
                ),
                _ => "unavailable".to_owned(),
            };
            let temperature = telemetry
                .temperature_c
                .map(|value| format!("{value}°C"))
                .unwrap_or_else(|| "unavailable".to_owned());
            format!(
                "GPU: {}; current NVIDIA telemetry: utilization {}, dedicated memory {}, temperature {}. Values are live driver readings, not a model-admission or backend qualification result.",
                telemetry.name, utilization, memory, temperature
            )
        } else {
            "GPU telemetry unavailable: nvidia-smi did not provide a readable NVIDIA GPU sample. This does not establish that the system has no GPU; it means this telemetry provider could not report one.".to_owned()
        }
    }
    #[cfg(not(windows))]
    {
        "GPU telemetry unavailable: this build has no reviewed live GPU telemetry provider for this operating system.".to_owned()
    }
}

/// Available bytes on the selected filesystem, never sys_info's unrelated root disk.
/// Unknown on platforms without a reviewed native volume adapter.
pub async fn usable_storage(root: &Path) -> Observation<u64> {
    #[cfg(unix)]
    {
        // First run may precede vault creation; nearest existing ancestor is the same volume.
        if let Some(path) = root.ancestors().find(|p| p.is_dir()).and_then(Path::to_str) {
            if let Some(out) = bounded_command("df", &["-Pk", path]).await {
                if let Some(bytes) = out
                    .lines()
                    .last()
                    .and_then(|l| l.split_whitespace().nth(3))
                    .and_then(|s| s.parse::<u64>().ok())
                    .and_then(|n| n.checked_mul(1024))
                {
                    return Observation::Detected(bytes);
                }
            }
        }
    }
    #[cfg(windows)]
    {
        // Same question df answers on Unix, from the same disk-volume source
        // Microsoft documents for it: GetDiskFreeSpaceExW, free bytes
        // available to the caller on the volume of the nearest existing
        // ancestor (the root may not exist before the vault is created).
        if let Some(path) = root.ancestors().find(|p| p.is_dir()).and_then(Path::to_str) {
            let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
            extern "system" {
                fn GetDiskFreeSpaceExW(
                    directory: *const u16,
                    free_bytes_available: *mut u64,
                    total_bytes: *mut u64,
                    total_free_bytes: *mut u64,
                ) -> i32;
            }
            let mut free = 0u64;
            let mut total = 0u64;
            let mut total_free = 0u64;
            // SAFETY: the buffer holds a NUL-terminated UTF-16 path; the three
            // u64 outputs are plain writes into locals sized for them.
            if unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, &mut total_free) }
                != 0
            {
                return Observation::Detected(free);
            }
        }
    }
    let _ = root;
    Observation::Unknown
}

pub async fn probe(root: &Path) -> DeviceProbe {
    probe_for(root, true).await
}
/// CPU-only acquisition does not need to launch a GPU utility on every checkpoint.
pub(crate) async fn cpu_probe(root: &Path) -> DeviceProbe {
    probe_for(root, false).await
}
async fn probe_for(root: &Path, query_gpu: bool) -> DeviceProbe {
    let memory = sys_info::mem_info().ok();
    let total = memory.as_ref().and_then(|m| m.total.checked_mul(1024));
    let available = memory
        .as_ref()
        .map(available_ram_kib)
        .and_then(|a| a.checked_mul(1024));
    let measured = |v: Option<u64>| v.map(Observation::Detected).unwrap_or(Observation::Unknown);
    let mut p = DeviceProbe {
        schema_version: SCHEMA_VERSION,
        probe_id: uuid::Uuid::new_v4().to_string(),
        captured_at_ms: now_ms(),
        device_class: Observation::Unknown,
        os: Observation::Detected(std::env::consts::OS.into()),
        os_version: sys_info::os_release()
            .map(Observation::Detected)
            .unwrap_or(Observation::Unknown),
        os_api_level: Observation::Unknown,
        abi: Observation::Detected(std::env::consts::ARCH.into()),
        cpu_features: Observation::Unknown,
        total_ram_bytes: measured(total.filter(|x| *x > 0)),
        available_ram_bytes: measured(available.filter(|x| total.is_some_and(|t| *x <= t))),
        gpu_name: Observation::Unknown,
        total_vram_bytes: Observation::Unknown,
        available_vram_bytes: Observation::Unknown,
        unified_memory: Observation::Unknown,
        low_memory_threshold_bytes: Observation::Unknown,
        native_budget_bytes: Observation::Unknown,
        heap_budget_bytes: Observation::Unknown,
        usable_storage_bytes: usable_storage(root).await,
        disk_bytes_per_second: Observation::Unknown,
        battery_percent: Observation::Unknown,
        thermal: Observation::Unknown,
        backends: vec![],
    };
    #[cfg(target_arch = "x86_64")]
    {
        let mut f = vec![];
        if std::is_x86_feature_detected!("avx") {
            f.push("avx".into());
        }
        if std::is_x86_feature_detected!("avx2") {
            f.push("avx2".into());
        }
        if std::is_x86_feature_detected!("fma") {
            f.push("fma".into());
        }
        if std::env::var_os("UNOONE_SMARTCORE_PROBE").as_deref() == Some(std::ffi::OsStr::new("1"))
        {
            for feature in unoone_runtime_select::smartcore::features() {
                if !f.iter().any(|known: &String| known == feature) {
                    f.push(feature.to_owned());
                }
            }
        }
        p.cpu_features = Observation::Detected(f);
    }
    if query_gpu {
        if let Some((name, total, free)) = bounded_command(
            "nvidia-smi",
            &[
                "--query-gpu=name,memory.total,memory.free",
                "--format=csv,noheader,nounits",
            ],
        )
        .await
        .as_deref()
        .and_then(parse_nvidia)
        {
            p.gpu_name = Observation::Detected(name);
            p.total_vram_bytes = Observation::Detected(total);
            p.available_vram_bytes = Observation::Detected(free);
            p.backends.push(BackendProbe {
                runtime: "llama.cpp".into(),
                runtime_version: "unknown".into(),
                backend: "cuda".into(),
                driver_version: "unknown".into(),
                health: Observation::Detected(BackendHealth::DetectedOnly),
            });
        }
    }
    // CPU/Metal/Vulkan backend health remains UNKNOWN, not inferred from OS or DLL presence.
    for backend in ["cpu", "metal", "vulkan"] {
        p.backends.push(BackendProbe {
            runtime: "llama.cpp".into(),
            runtime_version: "unknown".into(),
            backend: backend.into(),
            driver_version: "unknown".into(),
            health: Observation::Unknown,
        });
    }
    p.captured_at_ms = now_ms();
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpu_mib_conversion_and_unknown_not_zero() {
        assert_eq!(
            parse_nvidia("Fixture GPU, 8192, 4096\n"),
            Some(("Fixture GPU".into(), 8_589_934_592, 4_294_967_296))
        );
        assert!(parse_nvidia("GPU, N/A, N/A").is_none());
        assert!(parse_nvidia("GPU, 1, 2").is_none());
    }

    #[test]
    fn nvidia_live_telemetry_preserves_unknown_and_rejects_invalid_ranges() {
        assert_eq!(
            parse_nvidia_telemetry("Fixture RTX, 37, 4096, 8192, 61\n"),
            Some(NvidiaTelemetry {
                name: "Fixture RTX".to_owned(),
                utilization_percent: Some(37),
                memory_used_mib: Some(4096),
                memory_total_mib: Some(8192),
                temperature_c: Some(61),
            })
        );
        assert_eq!(
            parse_nvidia_telemetry("Integrated GPU, N/A, N/A, N/A, N/A\n"),
            Some(NvidiaTelemetry {
                name: "Integrated GPU".to_owned(),
                utilization_percent: None,
                memory_used_mib: None,
                memory_total_mib: None,
                temperature_c: None,
            })
        );
        assert!(parse_nvidia_telemetry("GPU, 101, 1, 2, 20")
            .is_some_and(|sample| { sample.utilization_percent.is_none() }));
        assert!(
            parse_nvidia_telemetry("GPU, 1, 3, 2, 20").is_some_and(|sample| {
                sample.memory_used_mib.is_none() && sample.memory_total_mib.is_none()
            })
        );
        assert!(parse_nvidia_telemetry("GPU, 1, 1, 2, 151")
            .is_some_and(|sample| { sample.temperature_c.is_none() }));
        assert!(parse_nvidia_telemetry("bad\u{7}gpu, 1, 1, 2, 20").is_none());
    }

    #[tokio::test]
    async fn actual_host_probe_never_promotes_backend() {
        let p = probe(Path::new("/tmp")).await;
        assert!(p
            .backends
            .iter()
            .all(|b| !matches!(b.health, Observation::Tested(_))));
        assert!(matches!(p.device_class, Observation::Unknown));
    }
}
