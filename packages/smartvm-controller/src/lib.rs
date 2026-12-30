//! Hardware-adaptive parent controller for the bounded SmartVM WASI worker.
//!
//! This is not a guest operating system. It launches one WASI worker in a
//! capability-free Windows AppContainer, verifies its token and Job Object
//! limits before resume, and exchanges one size-bounded request over private
//! inherited pipes. It never gives the worker a host path, network capability,
//! environment inherited from UnoOne, or an inherited handle beyond the two
//! protocol pipes.

use std::time::Duration;

pub const MIB: u64 = 1024 * 1024;
pub const MIN_AVAILABLE_AFTER_RESERVE: u64 = 192 * MIB;
pub const MAX_WORKER_COMMIT: u64 = 192 * MIB;
pub const MAX_WASM_LINEAR_MEMORY: u32 = 64 * 1024 * 1024;
pub const MAX_MODULE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_FUEL: u64 = 50_000_000;
pub const MAX_WALL_TIME: Duration = Duration::from_secs(25);
pub const MAX_WORKER_CPU_RATE_BASIS_POINTS: u32 = 1_000;
pub const HOST_CPU_RESERVE_BASIS_POINTS: u32 = 1_000;
pub const MIN_WORKER_CPU_RATE_BASIS_POINTS: u32 = 250;
const MAX_CPU_SAMPLE_GROUPS: usize = 256;
const CPU_SAMPLE_GROUPS_PER_BATCH: usize = 32;

/// Fresh Windows capacity observations. Commit headroom is separate from RAM;
/// both must fit so a worker does not rely on paging as a RAM substitute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapacitySnapshot {
    pub total_physical_bytes: u64,
    pub available_physical_bytes: u64,
    pub available_commit_bytes: u64,
    /// Short-window idle CPU capacity in basis points (10,000 = 100%).
    pub available_cpu_basis_points: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourcePlan {
    pub reserve_bytes: u64,
    pub process_commit_bytes: u64,
    pub wasm_memory_bytes: u32,
    pub output_bytes: u32,
    pub fuel: u64,
    pub cpu_rate_basis_points: u32,
    pub wall_time: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdmissionError {
    InvalidCapacity,
    InsufficientHeadroom {
        available_physical_bytes: u64,
        available_commit_bytes: u64,
        reserve_bytes: u64,
    },
    InsufficientCpuHeadroom {
        available_cpu_basis_points: u32,
        host_reserve_basis_points: u32,
        minimum_worker_basis_points: u32,
    },
}

impl std::fmt::Display for AdmissionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidCapacity => f.write_str("Windows returned an invalid capacity snapshot"),
            Self::InsufficientHeadroom {
                available_physical_bytes,
                available_commit_bytes,
                reserve_bytes,
            } => write!(
                f,
                "SmartVM deferred: available RAM {} MiB, commit {} MiB, required reserve {} MiB",
                available_physical_bytes / MIB,
                available_commit_bytes / MIB,
                reserve_bytes / MIB
            ),
            Self::InsufficientCpuHeadroom {
                available_cpu_basis_points,
                host_reserve_basis_points,
                minimum_worker_basis_points,
            } => write!(
                f,
                "SmartVM deferred: CPU headroom {:.1}% is below the {:.1}% host reserve plus {:.1}% minimum worker budget",
                *available_cpu_basis_points as f64 / 100.0,
                *host_reserve_basis_points as f64 / 100.0,
                *minimum_worker_basis_points as f64 / 100.0
            ),
        }
    }
}

impl std::error::Error for AdmissionError {}

/// Choose a conservative worker profile from current system capacity.
///
/// It protects 1/8 of installed RAM or 512 MiB (whichever is larger), leaves
/// at least 192 MiB beyond that reserve, caps worker private commit at 192
/// MiB, reserves 10% of measured CPU capacity for the host, and caps the job
/// at the smaller of 10% or remaining measured CPU headroom. WASI linear memory
/// shrinks with the available worker budget. This intentionally treats the
/// model's current RAM/commit use as already reflected in the OS snapshot;
/// callers must not add the model allocation again.
pub fn select_resource_plan(snapshot: CapacitySnapshot) -> Result<ResourcePlan, AdmissionError> {
    if snapshot.total_physical_bytes == 0
        || snapshot.available_physical_bytes == 0
        || snapshot.available_commit_bytes == 0
        || snapshot.available_cpu_basis_points > 10_000
    {
        return Err(AdmissionError::InvalidCapacity);
    }

    let reserve = (snapshot.total_physical_bytes / 8).max(512 * MIB);
    let usable = snapshot
        .available_physical_bytes
        .min(snapshot.available_commit_bytes)
        .saturating_sub(reserve);
    if usable < MIN_AVAILABLE_AFTER_RESERVE {
        return Err(AdmissionError::InsufficientHeadroom {
            available_physical_bytes: snapshot.available_physical_bytes,
            available_commit_bytes: snapshot.available_commit_bytes,
            reserve_bytes: reserve,
        });
    }

    let worker_cpu_rate = snapshot
        .available_cpu_basis_points
        .saturating_sub(HOST_CPU_RESERVE_BASIS_POINTS)
        .min(MAX_WORKER_CPU_RATE_BASIS_POINTS);
    if worker_cpu_rate < MIN_WORKER_CPU_RATE_BASIS_POINTS {
        return Err(AdmissionError::InsufficientCpuHeadroom {
            available_cpu_basis_points: snapshot.available_cpu_basis_points,
            host_reserve_basis_points: HOST_CPU_RESERVE_BASIS_POINTS,
            minimum_worker_basis_points: MIN_WORKER_CPU_RATE_BASIS_POINTS,
        });
    }

    let process_commit = (usable / 2).min(MAX_WORKER_COMMIT);
    let wasm_budget = process_commit.saturating_sub(64 * MIB);
    let wasm_memory = wasm_budget
        .min(u64::from(MAX_WASM_LINEAR_MEMORY))
        .max(64 * 1024) as u32;
    // Reduce guest work on constrained hosts. The independent wall/fuel,
    // memory, CPU and output caps remain active at every tier.
    let fuel = if process_commit < 128 * MIB {
        MAX_FUEL / 4
    } else if process_commit < 160 * MIB {
        MAX_FUEL / 2
    } else {
        MAX_FUEL
    };

    Ok(ResourcePlan {
        reserve_bytes: reserve,
        process_commit_bytes: process_commit,
        wasm_memory_bytes: wasm_memory,
        output_bytes: MAX_OUTPUT_BYTES as u32,
        fuel,
        cpu_rate_basis_points: worker_cpu_rate,
        wall_time: MAX_WALL_TIME,
    })
}

/// Convert two cumulative Windows CPU-time samples to idle capacity in basis
/// points. Kernel time includes idle time, so total capacity is kernel + user.
/// Combine independent per-group counter windows by processor-time, rather
/// than averaging group percentages. This remains accurate when groups have
/// different processor counts or slightly different sample durations.
fn cpu_idle_basis_points_for_groups(samples: &[((u64, u64, u64), (u64, u64, u64))]) -> Option<u32> {
    let mut idle_total = 0_u128;
    let mut busy_total = 0_u128;
    for (before, after) in samples {
        let idle = after.0.checked_sub(before.0)?;
        let kernel = after.1.checked_sub(before.1)?;
        let user = after.2.checked_sub(before.2)?;
        let total = u128::from(kernel) + u128::from(user);
        if total == 0 || u128::from(idle) > total {
            return None;
        }
        idle_total = idle_total.checked_add(u128::from(idle))?;
        busy_total = busy_total.checked_add(total)?;
    }
    if busy_total == 0 {
        return None;
    }
    u32::try_from((idle_total.checked_mul(10_000)?) / busy_total)
        .ok()
        .map(|value| value.min(10_000))
}

#[cfg(windows)]
mod windows {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::ffi::c_void;
    use std::ffi::OsString;
    use std::fs;
    use std::mem::{offset_of, size_of, zeroed};
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Foundation::{LocalFree, FILETIME};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
        GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_USER,
        TRUSTEE_W,
    };
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
        DeriveAppContainerSidFromAppContainerName, GetAppContainerFolderPath,
    };
    use windows_sys::Win32::Security::{
        CreateWellKnownSid, EqualSid, FreeSid, GetTokenInformation, TokenAppContainerSid,
        TokenCapabilities, TokenIsAppContainer, TokenUser, WinLocalSystemSid,
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, OBJECT_INHERIT_ACE,
        PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_CAPABILITIES, TOKEN_APPCONTAINER_INFORMATION,
        TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        ReadFile, WriteFile, FILE_ALL_ACCESS, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectCpuRateControlInformation,
        JobObjectExtendedLimitInformation, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
        JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_CPU_RATE_CONTROL_ENABLE, JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PRIORITY_CLASS,
        JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, GlobalMemoryStatusEx, RelationGroup, GROUP_AFFINITY,
        GROUP_RELATIONSHIP, MEMORYSTATUSEX, PROCESSOR_GROUP_INFO,
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetActiveProcessorGroupCount,
        GetCurrentProcess, GetCurrentThread, GetExitCodeProcess, GetSystemTimes,
        InitializeProcThreadAttributeList, OpenProcessToken, ResumeThread, SetThreadGroupAffinity,
        TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_NO_WINDOW,
        CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
        PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        STARTUPINFOW,
    };
    use windows_sys::Win32::System::IO::CancelSynchronousIo;

    const ERROR_BROKEN_PIPE: u32 = 109;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    const MAX_RESPONSE_BYTES: usize = 20 + MAX_OUTPUT_BYTES;
    const MAX_POLICY_TIME_MS: u32 = 25_000;

    static WORKER_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

    #[derive(Debug)]
    pub enum WorkerError {
        Admission(AdmissionError),
        InvalidRequest(&'static str),
        Windows(&'static str, u32),
        CpuSampleInvalid,
        CpuTopologyInvalid,
        IsolationVerification(&'static str),
        WorkerTimeout,
        WorkerCancelled,
        WorkerBusy,
        WorkerProtocol,
        WorkerRequestRejected,
        WorkerModuleRejected,
        WorkerFuelExhausted,
        WorkerGuestFailed,
        WorkerFailed,
        WorkerOutputTooLarge,
        WorkerThread,
        CleanupFailed(String, String),
        WorkerStopFailed(&'static str, u32),
        StagedWorkerCleanup(String),
    }

    impl std::fmt::Display for WorkerError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Admission(e) => e.fmt(f),
                Self::InvalidRequest(reason) => write!(f, "invalid SmartVM request: {reason}"),
                Self::Windows(api, code) => write!(f, "Windows {api} failed (error {code})"),
                Self::CpuSampleInvalid => {
                    f.write_str("Windows CPU usage sample was invalid; SmartVM was not started")
                }
                Self::CpuTopologyInvalid => f.write_str(
                    "Windows processor-group topology could not be sampled safely; SmartVM was not started",
                ),
                Self::IsolationVerification(reason) => {
                    write!(f, "SmartVM isolation verification failed: {reason}")
                }
                Self::WorkerTimeout => f.write_str("SmartVM worker exceeded its wall-clock limit"),
                Self::WorkerCancelled => f.write_str("SmartVM worker was cancelled by the harness"),
                Self::WorkerBusy => f.write_str("another SmartVM worker is already active"),
                Self::WorkerProtocol => {
                    f.write_str("SmartVM worker returned an invalid protocol frame")
                }
                Self::WorkerRequestRejected => {
                    f.write_str("SmartVM worker rejected the bounded request")
                }
                Self::WorkerModuleRejected => {
                    f.write_str("SmartVM rejected the WebAssembly module before execution")
                }
                Self::WorkerFuelExhausted => {
                    f.write_str("SmartVM guest instruction fuel was exhausted")
                }
                Self::WorkerGuestFailed => {
                    f.write_str("SmartVM WASI guest trapped or returned an error")
                }
                Self::WorkerFailed => f.write_str("SmartVM worker rejected or failed the module"),
                Self::WorkerOutputTooLarge => f.write_str("SmartVM worker exceeded its output cap"),
                Self::WorkerThread => f.write_str("SmartVM pipe worker thread failed"),
                Self::CleanupFailed(run, cleanup) => {
                    write!(f, "SmartVM operation failed ({run}) and cleanup failed ({cleanup})")
                }
                Self::WorkerStopFailed(api, code) => write!(
                    f,
                    "SmartVM worker shutdown could not be verified at {api} (error {code})"
                ),
                Self::StagedWorkerCleanup(error) => {
                    write!(f, "SmartVM staged-worker cleanup failed ({error})")
                }
            }
        }
    }

    impl std::error::Error for WorkerError {}

    impl From<AdmissionError> for WorkerError {
        fn from(value: AdmissionError) -> Self {
            Self::Admission(value)
        }
    }

    #[derive(Debug)]
    pub struct WorkerResult {
        pub stdout: Vec<u8>,
        pub fuel_used: u64,
        pub elapsed: Duration,
        pub plan: ResourcePlan,
    }

    struct StagedWorker(Option<PathBuf>);

    impl StagedWorker {
        fn path(&self) -> &Path {
            self.0.as_deref().expect("staged worker path is present")
        }

        fn cleanup(mut self) -> Result<(), WorkerError> {
            let Some(path) = self.0.take() else {
                return Ok(());
            };
            match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(first_error) => match fs::remove_file(&path) {
                    Ok(()) => Ok(()),
                    Err(retry_error) => Err(WorkerError::StagedWorkerCleanup(format!(
                        "initial attempt: {first_error}; retry: {retry_error}"
                    ))),
                },
            }
        }
    }

    impl Drop for StagedWorker {
        fn drop(&mut self) {
            if let Some(path) = self.0.take() {
                // Best-effort panic/unwind fallback. Normal returns call
                // cleanup() and surface failures to the harness.
                let _ = fs::remove_file(path);
            }
        }
    }

    pub fn current_capacity() -> Result<CapacitySnapshot, WorkerError> {
        let processor_groups = processor_group_affinities()?;
        let group_samples = sample_cpu_groups(&processor_groups)?;
        let processor_groups_after = processor_group_affinities()?;
        if processor_groups.len() != processor_groups_after.len()
            || processor_groups
                .iter()
                .zip(&processor_groups_after)
                .any(|(before, after)| before.Group != after.Group || before.Mask != after.Mask)
        {
            return Err(WorkerError::CpuTopologyInvalid);
        }
        let available_cpu_basis_points = cpu_idle_basis_points_for_groups(&group_samples)
            .ok_or(WorkerError::CpuSampleInvalid)?;

        let mut state: MEMORYSTATUSEX = unsafe { zeroed() };
        state.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut state) } == 0 {
            return Err(WorkerError::Windows("GlobalMemoryStatusEx", unsafe {
                GetLastError()
            }));
        }
        Ok(CapacitySnapshot {
            total_physical_bytes: state.ullTotalPhys,
            available_physical_bytes: state.ullAvailPhys,
            available_commit_bytes: state.ullAvailPageFile,
            available_cpu_basis_points,
        })
    }

    fn filetime_ticks(value: FILETIME) -> u64 {
        (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
    }

    fn system_cpu_times() -> Result<(u64, u64, u64), WorkerError> {
        let mut idle: FILETIME = unsafe { zeroed() };
        let mut kernel: FILETIME = unsafe { zeroed() };
        let mut user: FILETIME = unsafe { zeroed() };
        if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
            return Err(WorkerError::Windows("GetSystemTimes", unsafe {
                GetLastError()
            }));
        }
        Ok((
            filetime_ticks(idle),
            filetime_ticks(kernel),
            filetime_ticks(user),
        ))
    }

    /// Read the active masks for every Windows processor group. GetSystemTimes
    /// is group-local above 64 logical processors, so a single caller-thread
    /// sample would misstate total host headroom. The Windows topology API
    /// supplies the exact active mask needed to pin one short-lived sampler to
    /// each group.
    fn processor_group_affinities() -> Result<Vec<GROUP_AFFINITY>, WorkerError> {
        let active_groups = unsafe { GetActiveProcessorGroupCount() } as usize;
        if active_groups == 0 || active_groups > MAX_CPU_SAMPLE_GROUPS {
            return Err(WorkerError::CpuTopologyInvalid);
        }

        let mut required_bytes = 0_u32;
        let size_probe = unsafe {
            GetLogicalProcessorInformationEx(RelationGroup, null_mut(), &mut required_bytes)
        };
        let size_error = unsafe { GetLastError() };
        if size_probe != 0
            || size_error != ERROR_INSUFFICIENT_BUFFER
            || required_bytes == 0
            || required_bytes as usize > 1024 * 1024
        {
            return Err(WorkerError::Windows(
                "GetLogicalProcessorInformationEx(size)",
                size_error,
            ));
        }

        let mut buffer = vec![0_u8; required_bytes as usize];
        let mut returned_bytes = required_bytes;
        if unsafe {
            GetLogicalProcessorInformationEx(
                RelationGroup,
                buffer.as_mut_ptr().cast(),
                &mut returned_bytes,
            )
        } == 0
        {
            return Err(WorkerError::Windows(
                "GetLogicalProcessorInformationEx",
                unsafe { GetLastError() },
            ));
        }
        if returned_bytes as usize > buffer.len() {
            return Err(WorkerError::CpuTopologyInvalid);
        }
        parse_processor_group_affinities(&buffer[..returned_bytes as usize], active_groups)
    }

    fn parse_processor_group_affinities(
        buffer: &[u8],
        active_groups: usize,
    ) -> Result<Vec<GROUP_AFFINITY>, WorkerError> {
        if active_groups == 0 || active_groups > MAX_CPU_SAMPLE_GROUPS {
            return Err(WorkerError::CpuTopologyInvalid);
        }
        let record_header = offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous);
        let group_info_offset = offset_of!(GROUP_RELATIONSHIP, GroupInfo);
        let mut groups = Vec::with_capacity(active_groups);
        let mut offset = 0_usize;
        let returned = buffer.len();
        while offset < returned {
            let remaining = returned.saturating_sub(offset);
            if remaining < record_header {
                return Err(WorkerError::CpuTopologyInvalid);
            }
            let record = unsafe { buffer.as_ptr().add(offset) };
            let relationship = unsafe { std::ptr::read_unaligned(record.cast::<i32>()) };
            let record_size =
                unsafe { std::ptr::read_unaligned(record.add(size_of::<i32>()).cast::<u32>()) }
                    as usize;
            if record_size < record_header || record_size > remaining {
                return Err(WorkerError::CpuTopologyInvalid);
            }

            if relationship == RelationGroup {
                let group_data = unsafe { record.add(record_header) };
                if record_size < record_header + group_info_offset {
                    return Err(WorkerError::CpuTopologyInvalid);
                }
                // GROUP_RELATIONSHIP ends in a variable-length GroupInfo
                // array. Read only its fixed-size count field here; reading
                // the Rust one-entry array struct before validating Size could
                // read beyond a truncated Windows record.
                let count = usize::from(unsafe {
                    std::ptr::read_unaligned(group_data.add(size_of::<u16>()).cast::<u16>())
                });
                let entries_bytes = count
                    .checked_mul(size_of::<PROCESSOR_GROUP_INFO>())
                    .ok_or(WorkerError::CpuTopologyInvalid)?;
                let required_record_size = record_header
                    .checked_add(group_info_offset)
                    .and_then(|bytes| bytes.checked_add(entries_bytes))
                    .ok_or(WorkerError::CpuTopologyInvalid)?;
                if count == 0
                    || count != active_groups
                    || required_record_size > record_size
                    || groups.len().saturating_add(count) > MAX_CPU_SAMPLE_GROUPS
                {
                    return Err(WorkerError::CpuTopologyInvalid);
                }

                for index in 0..count {
                    let entry = unsafe {
                        group_data
                            .add(group_info_offset + index * size_of::<PROCESSOR_GROUP_INFO>())
                    };
                    let group_info =
                        unsafe { std::ptr::read_unaligned(entry.cast::<PROCESSOR_GROUP_INFO>()) };
                    if group_info.ActiveProcessorCount == 0
                        || group_info.ActiveProcessorMask == 0
                        || group_info.ActiveProcessorMask.count_ones()
                            != u32::from(group_info.ActiveProcessorCount)
                    {
                        return Err(WorkerError::CpuTopologyInvalid);
                    }
                    groups.push(GROUP_AFFINITY {
                        Mask: group_info.ActiveProcessorMask,
                        Group: u16::try_from(index).map_err(|_| WorkerError::CpuTopologyInvalid)?,
                        Reserved: [0; 3],
                    });
                }
            }
            offset = offset
                .checked_add(record_size)
                .ok_or(WorkerError::CpuTopologyInvalid)?;
        }
        if offset != returned || groups.len() != active_groups {
            return Err(WorkerError::CpuTopologyInvalid);
        }
        Ok(groups)
    }

    /// Sample groups concurrently in small bounded batches. Each worker thread
    /// is pinned to precisely one active group before reading GetSystemTimes;
    /// the process/thread affinity is not modified outside these disposable
    /// probe threads.
    fn sample_cpu_groups(
        groups: &[GROUP_AFFINITY],
    ) -> Result<Vec<((u64, u64, u64), (u64, u64, u64))>, WorkerError> {
        let mut samples = Vec::with_capacity(groups.len());
        for batch in groups.chunks(CPU_SAMPLE_GROUPS_PER_BATCH) {
            let batch_samples = thread::scope(|scope| {
                let handles = batch
                    .iter()
                    .copied()
                    .map(|group| scope.spawn(move || sample_cpu_group(group)))
                    .collect::<Vec<_>>();
                handles
                    .into_iter()
                    .map(|handle| handle.join().map_err(|_| WorkerError::WorkerThread)?)
                    .collect::<Result<Vec<_>, _>>()
            })?;
            samples.extend(batch_samples);
        }
        if samples.len() != groups.len() {
            return Err(WorkerError::CpuSampleInvalid);
        }
        Ok(samples)
    }

    fn sample_cpu_group(
        group: GROUP_AFFINITY,
    ) -> Result<((u64, u64, u64), (u64, u64, u64)), WorkerError> {
        if unsafe { SetThreadGroupAffinity(GetCurrentThread(), &group, null_mut()) } == 0 {
            return Err(WorkerError::Windows("SetThreadGroupAffinity", unsafe {
                GetLastError()
            }));
        }
        let before = system_cpu_times()?;
        thread::sleep(Duration::from_millis(200));
        let after = system_cpu_times()?;
        Ok((before, after))
    }

    #[cfg(test)]
    mod staged_worker_tests {
        use super::*;

        fn unique_path(label: &str) -> PathBuf {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            std::env::temp_dir().join(format!("unoone-smartvm-{label}-{nonce}"))
        }

        #[test]
        fn staged_worker_cleanup_removes_the_file() {
            let path = unique_path("cleanup");
            fs::write(&path, b"staged worker test").unwrap();
            let worker = StagedWorker(Some(path.clone()));

            worker.cleanup().unwrap();

            assert!(!path.exists(), "staged worker must be removed");
        }

        #[test]
        fn staged_worker_cleanup_failure_is_reported() {
            let path = unique_path("cleanup-error");
            fs::create_dir(&path).unwrap();

            let result = StagedWorker(Some(path.clone())).cleanup();

            assert!(matches!(result, Err(WorkerError::StagedWorkerCleanup(_))));
            fs::remove_dir(path).unwrap();
        }
    }

    #[cfg(test)]
    mod topology_tests {
        use super::*;

        fn group_topology_fixture(groups: &[(usize, u8)]) -> Vec<u8> {
            let header = offset_of!(SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX, Anonymous);
            let group_info_offset = offset_of!(GROUP_RELATIONSHIP, GroupInfo);
            let record_size =
                header + group_info_offset + groups.len() * size_of::<PROCESSOR_GROUP_INFO>();
            let mut bytes = vec![0_u8; record_size];
            let record = bytes.as_mut_ptr();
            unsafe {
                std::ptr::write_unaligned(record.cast::<i32>(), RelationGroup);
                std::ptr::write_unaligned(
                    record.add(size_of::<i32>()).cast::<u32>(),
                    record_size as u32,
                );
                let group_data = record.add(header);
                std::ptr::write_unaligned(group_data.cast::<u16>(), groups.len() as u16);
                std::ptr::write_unaligned(
                    group_data.add(size_of::<u16>()).cast::<u16>(),
                    groups.len() as u16,
                );
                for (index, (mask, count)) in groups.iter().copied().enumerate() {
                    let info = PROCESSOR_GROUP_INFO {
                        MaximumProcessorCount: count,
                        ActiveProcessorCount: count,
                        Reserved: [0; 38],
                        ActiveProcessorMask: mask,
                    };
                    let entry = group_data
                        .add(group_info_offset + index * size_of::<PROCESSOR_GROUP_INFO>());
                    std::ptr::write_unaligned(entry.cast::<PROCESSOR_GROUP_INFO>(), info);
                }
            }
            bytes
        }

        #[test]
        fn parses_and_validates_every_active_group_mask() {
            let bytes = group_topology_fixture(&[(0b0011, 2), (0b1001, 2)]);
            let groups = parse_processor_group_affinities(&bytes, 2).unwrap();
            assert_eq!(groups.len(), 2);
            assert_eq!((groups[0].Group, groups[0].Mask), (0, 0b0011));
            assert_eq!((groups[1].Group, groups[1].Mask), (1, 0b1001));
            assert!(matches!(
                parse_processor_group_affinities(&bytes, 1),
                Err(WorkerError::CpuTopologyInvalid)
            ));
        }

        #[test]
        fn refuses_malformed_group_masks_and_record_bounds() {
            let bad_mask = group_topology_fixture(&[(0b0010, 2)]);
            assert!(matches!(
                parse_processor_group_affinities(&bad_mask, 1),
                Err(WorkerError::CpuTopologyInvalid)
            ));

            let mut truncated = group_topology_fixture(&[(0b0001, 1), (0b0010, 1)]);
            truncated[4..8].copy_from_slice(&8_u32.to_ne_bytes());
            assert!(matches!(
                parse_processor_group_affinities(&truncated, 2),
                Err(WorkerError::CpuTopologyInvalid)
            ));
        }
    }

    pub fn run_isolated(
        worker_exe: &Path,
        expected_worker_sha256: [u8; 32],
        module: &[u8],
        input: &[u8],
    ) -> Result<WorkerResult, WorkerError> {
        run_isolated_cancellable(worker_exe, expected_worker_sha256, module, input, || false)
    }

    /// Run with a host-owned cancellation signal. The worker stays in its
    /// verified Job Object; cancellation terminates the whole job and waits
    /// for the child/pipe reader to exit before AppContainer cleanup.
    pub fn run_isolated_cancellable(
        worker_exe: &Path,
        expected_worker_sha256: [u8; 32],
        module: &[u8],
        input: &[u8],
        is_cancelled: impl Fn() -> bool,
    ) -> Result<WorkerResult, WorkerError> {
        if is_cancelled() {
            return Err(WorkerError::WorkerCancelled);
        }
        if module.is_empty() || module.len() > MAX_MODULE_BYTES {
            return Err(WorkerError::InvalidRequest(
                "module size is outside 1..=4 MiB",
            ));
        }
        if input.len() > MAX_INPUT_BYTES {
            return Err(WorkerError::InvalidRequest("input exceeds 8 MiB"));
        }
        if !worker_exe.is_absolute() || !worker_exe.is_file() {
            return Err(WorkerError::InvalidRequest(
                "verified worker path must be an existing absolute file",
            ));
        }
        if sha256_file(worker_exe)? != expected_worker_sha256 {
            return Err(WorkerError::InvalidRequest(
                "worker SHA-256 does not match the trusted package manifest",
            ));
        }
        if is_cancelled() {
            return Err(WorkerError::WorkerCancelled);
        }
        let lock = WORKER_LOCK.get_or_init(|| Mutex::new(()));
        let _single_worker = match lock.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::WouldBlock) => return Err(WorkerError::WorkerBusy),
            Err(std::sync::TryLockError::Poisoned(_)) => return Err(WorkerError::WorkerFailed),
        };
        if is_cancelled() {
            return Err(WorkerError::WorkerCancelled);
        }
        let plan = select_resource_plan(current_capacity()?)?;
        if is_cancelled() {
            return Err(WorkerError::WorkerCancelled);
        }
        launch_and_run(
            worker_exe,
            expected_worker_sha256,
            module,
            input,
            plan,
            &is_cancelled,
        )
    }

    struct OwnedHandle(HANDLE);

    // The wrapper uniquely owns the HANDLE and its Drop closes it once. Moving
    // that ownership into a pipe thread is safe; sharing it is not permitted.
    unsafe impl Send for OwnedHandle {}

    impl OwnedHandle {
        fn new(handle: HANDLE, api: &'static str) -> Result<Self, WorkerError> {
            if handle.is_null() || handle as isize == -1 {
                return Err(WorkerError::Windows(api, unsafe { GetLastError() }));
            }
            Ok(Self(handle))
        }

        fn raw(&self) -> HANDLE {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 as isize != -1 {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct OwnedSid(*mut c_void);

    impl Drop for OwnedSid {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    FreeSid(self.0);
                }
            }
        }
    }

    struct AppContainerProfile {
        name: Vec<u16>,
        deleted: bool,
    }

    impl AppContainerProfile {
        fn delete(mut self) -> Result<(), WorkerError> {
            let hr = unsafe { DeleteAppContainerProfile(self.name.as_ptr()) };
            if hr < 0 {
                return Err(WorkerError::Windows("DeleteAppContainerProfile", hr as u32));
            }
            self.deleted = true;
            Ok(())
        }
    }

    impl Drop for AppContainerProfile {
        fn drop(&mut self) {
            // The explicit delete path reports failures. Drop retries once if
            // that failed, matching the Windows API guidance that a failed
            // deletion leaves the profile state undetermined.
            if !self.deleted {
                unsafe {
                    DeleteAppContainerProfile(self.name.as_ptr());
                }
            }
        }
    }

    struct AttributeList {
        list: *mut c_void,
        storage: Vec<usize>,
    }

    impl Drop for AttributeList {
        fn drop(&mut self) {
            if !self.list.is_null() {
                unsafe {
                    DeleteProcThreadAttributeList(self.list);
                }
            }
            let _ = &self.storage;
        }
    }

    fn win_error(api: &'static str) -> WorkerError {
        WorkerError::Windows(api, unsafe { GetLastError() })
    }

    fn new_appcontainer_profile_name() -> Vec<u16> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!("UnoOne.SmartVM.{}.{nonce}", std::process::id())
            .encode_utf16()
            .chain(Some(0))
            .collect()
    }

    fn create_appcontainer_profile(
        name: Vec<u16>,
    ) -> Result<(OwnedSid, AppContainerProfile), WorkerError> {
        let mut sid = null_mut();
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if hr >= 0 {
            if !sid.is_null() {
                return Ok((
                    OwnedSid(sid),
                    AppContainerProfile {
                        name,
                        deleted: false,
                    },
                ));
            }
            let _ = unsafe { DeleteAppContainerProfile(name.as_ptr()) };
            return Err(WorkerError::IsolationVerification(
                "Windows created an AppContainer profile without returning its SID",
            ));
        }
        // Match Microsoft's documented creation order: Derive only when the
        // named profile already exists. Deriving first can produce a valid SID
        // without provisioning its profile/data directory on some Windows
        // builds, which later makes CreateProcess fail with ERROR_FILE_NOT_FOUND.
        if hr as u32 != 0x8007_00B7 {
            return Err(WorkerError::Windows("CreateAppContainerProfile", hr as u32));
        }
        let profile = AppContainerProfile {
            name: name.clone(),
            deleted: false,
        };
        let derive = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
        if derive < 0 || sid.is_null() {
            return Err(WorkerError::Windows(
                "DeriveAppContainerSidFromAppContainerName",
                derive as u32,
            ));
        }
        Ok((OwnedSid(sid), profile))
    }

    fn appcontainer_data_path(
        sid: *mut c_void,
        profile_name: &[u16],
    ) -> Result<PathBuf, WorkerError> {
        let mut sid_text: windows_sys::core::PWSTR = null_mut();
        if unsafe { ConvertSidToStringSidW(sid, &mut sid_text) } == 0 || sid_text.is_null() {
            return Err(win_error("ConvertSidToStringSidW"));
        }
        let mut sid_len = 0_usize;
        while sid_len < 256 && unsafe { *sid_text.add(sid_len) } != 0 {
            sid_len += 1;
        }
        if sid_len == 256 {
            unsafe {
                LocalFree(sid_text.cast());
            }
            return Err(WorkerError::IsolationVerification(
                "AppContainer SID string was not terminated",
            ));
        }
        let sid_string = unsafe { std::slice::from_raw_parts(sid_text, sid_len + 1) };
        let mut folder: windows_sys::core::PWSTR = null_mut();
        let hr = unsafe { GetAppContainerFolderPath(sid_string.as_ptr(), &mut folder) };
        unsafe {
            LocalFree(sid_text.cast());
        }
        if hr < 0 || folder.is_null() {
            if !folder.is_null() {
                unsafe {
                    CoTaskMemFree(folder.cast());
                }
            }
            let local = std::env::var_os("LOCALAPPDATA")
                .ok_or(WorkerError::Windows("GetAppContainerFolderPath", hr as u32))?;
            let profile =
                String::from_utf16_lossy(&profile_name[..profile_name.len().saturating_sub(1)]);
            return Ok(PathBuf::from(local)
                .join("Packages")
                .join(profile)
                .join("AC"));
        }
        let mut path_len = 0_usize;
        while path_len < 32_768 && unsafe { *folder.add(path_len) } != 0 {
            path_len += 1;
        }
        if path_len == 32_768 {
            unsafe {
                CoTaskMemFree(folder.cast());
            }
            return Err(WorkerError::IsolationVerification(
                "AppContainer data path was not terminated",
            ));
        }
        let path = unsafe { OsString::from_wide(std::slice::from_raw_parts(folder, path_len)) };
        unsafe {
            CoTaskMemFree(folder.cast());
        }
        Ok(PathBuf::from(path))
    }

    fn sha256_file(path: &Path) -> Result<[u8; 32], WorkerError> {
        let metadata = fs::metadata(path)
            .map_err(|_| WorkerError::InvalidRequest("worker metadata could not be read"))?;
        if metadata.len() == 0 || metadata.len() > 32 * MIB {
            return Err(WorkerError::InvalidRequest(
                "worker binary size is outside 1..=32 MiB",
            ));
        }
        let bytes = fs::read(path)
            .map_err(|_| WorkerError::InvalidRequest("worker bytes could not be read"))?;
        Ok(Sha256::digest(bytes).into())
    }

    fn stage_worker(
        worker_exe: &Path,
        sid: *mut c_void,
        profile_name: &[u16],
        expected_worker_sha256: [u8; 32],
    ) -> Result<StagedWorker, WorkerError> {
        let root = appcontainer_data_path(sid, profile_name)?.join("UnoOneWorker");
        fs::create_dir_all(&root).map_err(|_| {
            WorkerError::IsolationVerification("AppContainer data directory could not be prepared")
        })?;
        set_worker_directory_acl(&root, sid)?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let staged = root.join(format!(
            "unoone-smartvm-worker-{}-{nonce}.exe",
            std::process::id()
        ));
        fs::copy(worker_exe, &staged).map_err(|_| {
            WorkerError::IsolationVerification(
                "worker could not be staged in its AppContainer data area",
            )
        })?;
        let staged_hash = match sha256_file(&staged) {
            Ok(hash) => hash,
            Err(run_error) => {
                return match fs::remove_file(&staged) {
                    Ok(()) => Err(run_error),
                    Err(cleanup_error) => Err(WorkerError::CleanupFailed(
                        run_error.to_string(),
                        cleanup_error.to_string(),
                    )),
                };
            }
        };
        if staged_hash != expected_worker_sha256 {
            return match fs::remove_file(&staged) {
                Ok(()) => Err(WorkerError::IsolationVerification(
                    "staged worker hash differs from the package-verified source",
                )),
                Err(cleanup_error) => Err(WorkerError::CleanupFailed(
                    "staged worker hash differed from the package-verified source".into(),
                    cleanup_error.to_string(),
                )),
            };
        }
        Ok(StagedWorker(Some(staged)))
    }

    fn set_worker_directory_acl(
        path: &Path,
        appcontainer_sid: *mut c_void,
    ) -> Result<(), WorkerError> {
        use std::os::windows::ffi::OsStrExt;

        let mut token = null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(win_error("OpenProcessToken(parent)"));
        }
        let token = OwnedHandle::new(token, "OpenProcessToken(parent)")?;
        let mut needed = 0_u32;
        unsafe {
            GetTokenInformation(token.0, TokenUser, null_mut(), 0, &mut needed);
        }
        if needed < size_of::<TOKEN_USER>() as u32 {
            return Err(WorkerError::IsolationVerification(
                "could not query current user SID",
            ));
        }
        let mut token_user_bytes = vec![0_u8; needed as usize];
        let mut returned = 0_u32;
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                token_user_bytes.as_mut_ptr().cast(),
                needed,
                &mut returned,
            )
        } == 0
        {
            return Err(win_error("GetTokenInformation(TokenUser)"));
        }
        let user_sid = unsafe { (*(token_user_bytes.as_ptr().cast::<TOKEN_USER>())).User.Sid };

        let mut system_sid = [0_u8; 68];
        let mut system_sid_len = system_sid.len() as u32;
        if unsafe {
            CreateWellKnownSid(
                WinLocalSystemSid,
                null_mut(),
                system_sid.as_mut_ptr().cast(),
                &mut system_sid_len,
            )
        } == 0
        {
            return Err(win_error("CreateWellKnownSid(LOCAL_SYSTEM)"));
        }

        let make_entry = |sid: *mut c_void, permissions: u32| EXPLICIT_ACCESS_W {
            grfAccessPermissions: permissions,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
            Trustee: TRUSTEE_W {
                pMultipleTrustee: null_mut(),
                MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
                TrusteeForm: TRUSTEE_IS_SID,
                TrusteeType: TRUSTEE_IS_USER,
                ptstrName: sid.cast(),
            },
        };
        let entries = [
            make_entry(user_sid, FILE_ALL_ACCESS),
            make_entry(system_sid.as_mut_ptr().cast(), FILE_ALL_ACCESS),
            make_entry(appcontainer_sid, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE),
        ];
        let mut acl = null_mut();
        let status =
            unsafe { SetEntriesInAclW(entries.len() as u32, entries.as_ptr(), null(), &mut acl) };
        if status != 0 || acl.is_null() {
            return Err(WorkerError::Windows("SetEntriesInAclW", status));
        }
        let path_wide = path
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>();
        let status = unsafe {
            SetNamedSecurityInfoW(
                path_wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                acl,
                null_mut(),
            )
        };
        unsafe {
            LocalFree(acl.cast());
        }
        if status != 0 {
            return Err(WorkerError::Windows(
                "SetNamedSecurityInfoW(worker folder DACL)",
                status,
            ));
        }
        Ok(())
    }

    fn make_attribute_list(
        security: &SECURITY_CAPABILITIES,
        inherited: &[HANDLE],
    ) -> Result<AttributeList, WorkerError> {
        let mut required = 0_usize;
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut required);
        }
        if required == 0 {
            return Err(win_error("InitializeProcThreadAttributeList(size)"));
        }
        let mut storage = vec![0_usize; required.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast::<c_void>();
        if unsafe { InitializeProcThreadAttributeList(list, 2, 0, &mut required) } == 0 {
            return Err(win_error("InitializeProcThreadAttributeList"));
        }
        let security_ok = unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                (security as *const SECURITY_CAPABILITIES).cast(),
                size_of::<SECURITY_CAPABILITIES>(),
                null_mut(),
                null(),
            )
        };
        let handles_ok = unsafe {
            UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                inherited.as_ptr().cast(),
                size_of_val(inherited),
                null_mut(),
                null(),
            )
        };
        if security_ok == 0 || handles_ok == 0 {
            unsafe {
                DeleteProcThreadAttributeList(list);
            }
            return Err(win_error("UpdateProcThreadAttribute"));
        }
        Ok(AttributeList { list, storage })
    }

    fn configure_job(job: HANDLE, plan: ResourcePlan) -> Result<(), WorkerError> {
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
            | JOB_OBJECT_LIMIT_PRIORITY_CLASS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.BasicLimitInformation.PriorityClass = BELOW_NORMAL_PRIORITY_CLASS;
        limits.ProcessMemoryLimit = plan.process_commit_bytes as usize;
        if unsafe {
            windows_sys::Win32::System::JobObjects::SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(win_error("SetInformationJobObject(extended limits)"));
        }

        let cpu = JOBOBJECT_CPU_RATE_CONTROL_INFORMATION {
            ControlFlags: JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP,
            Anonymous: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION_0 {
                CpuRate: plan.cpu_rate_basis_points,
            },
        };
        if unsafe {
            windows_sys::Win32::System::JobObjects::SetInformationJobObject(
                job,
                JobObjectCpuRateControlInformation,
                (&cpu as *const JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(win_error("SetInformationJobObject(CPU hard cap)"));
        }

        let mut verified: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        if unsafe {
            windows_sys::Win32::System::JobObjects::QueryInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&mut verified as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                null_mut(),
            )
        } == 0
            || verified.BasicLimitInformation.LimitFlags & limits.BasicLimitInformation.LimitFlags
                != limits.BasicLimitInformation.LimitFlags
            || verified.BasicLimitInformation.ActiveProcessLimit != 1
            || verified.ProcessMemoryLimit != plan.process_commit_bytes as usize
        {
            return Err(WorkerError::IsolationVerification(
                "Job Object memory/process policy did not read back exactly",
            ));
        }
        let mut verified_cpu: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = unsafe { zeroed() };
        if unsafe {
            windows_sys::Win32::System::JobObjects::QueryInformationJobObject(
                job,
                JobObjectCpuRateControlInformation,
                (&mut verified_cpu as *mut JOBOBJECT_CPU_RATE_CONTROL_INFORMATION).cast(),
                size_of::<JOBOBJECT_CPU_RATE_CONTROL_INFORMATION>() as u32,
                null_mut(),
            )
        } == 0
            || verified_cpu.ControlFlags
                & (JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP)
                != (JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP)
            || unsafe { verified_cpu.Anonymous.CpuRate } != plan.cpu_rate_basis_points
        {
            return Err(WorkerError::IsolationVerification(
                "Job Object CPU hard cap did not read back exactly",
            ));
        }
        Ok(())
    }

    fn verify_child_token(
        process: HANDLE,
        expected_sid: *mut c_void,
    ) -> Result<OwnedHandle, WorkerError> {
        let mut token = null_mut();
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return Err(win_error("OpenProcessToken(child)"));
        }
        let token = OwnedHandle::new(token, "OpenProcessToken(child)")?;

        let mut is_container = 0_i32;
        let mut returned = 0_u32;
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenIsAppContainer,
                (&mut is_container as *mut i32).cast(),
                size_of::<i32>() as u32,
                &mut returned,
            )
        } == 0
            || returned < size_of::<i32>() as u32
            || is_container == 0
        {
            return Err(WorkerError::IsolationVerification(
                "child token is not an AppContainer",
            ));
        }

        let mut required = 0_u32;
        unsafe {
            GetTokenInformation(token.0, TokenAppContainerSid, null_mut(), 0, &mut required);
        }
        if required < size_of::<TOKEN_APPCONTAINER_INFORMATION>() as u32
            || unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER
        {
            return Err(WorkerError::IsolationVerification(
                "could not query child AppContainer SID",
            ));
        }
        let mut sid_bytes = vec![0_u8; required as usize];
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenAppContainerSid,
                sid_bytes.as_mut_ptr().cast(),
                required,
                &mut returned,
            )
        } == 0
        {
            return Err(win_error("GetTokenInformation(TokenAppContainerSid)"));
        }
        let info = unsafe { &*(sid_bytes.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>()) };
        if info.TokenAppContainer.is_null()
            || unsafe { EqualSid(info.TokenAppContainer, expected_sid) } == 0
        {
            return Err(WorkerError::IsolationVerification(
                "child AppContainer SID does not match the private worker profile",
            ));
        }

        let mut cap_bytes = vec![0_u8; 64 * 1024];
        if unsafe {
            GetTokenInformation(
                token.0,
                TokenCapabilities,
                cap_bytes.as_mut_ptr().cast(),
                cap_bytes.len() as u32,
                &mut returned,
            )
        } == 0
        {
            return Err(win_error("GetTokenInformation(TokenCapabilities)"));
        }
        let cap_count = unsafe { *(cap_bytes.as_ptr().cast::<u32>()) };
        if cap_count != 0 {
            return Err(WorkerError::IsolationVerification(
                "worker token unexpectedly has capabilities",
            ));
        }
        Ok(token)
    }

    fn make_environment(appcontainer_root: &Path) -> Result<(Vec<u16>, Vec<u16>), WorkerError> {
        use std::os::windows::ffi::OsStrExt;
        let system_root = std::env::var_os("SystemRoot")
            .ok_or(WorkerError::InvalidRequest("Windows SystemRoot is not set"))?;
        let root = system_root.to_string_lossy();
        let system32 = Path::new(root.as_ref()).join("System32");
        let app_local = appcontainer_root.to_string_lossy();
        let temp = appcontainer_root
            .join("Temp")
            .to_string_lossy()
            .into_owned();
        // Pass only the runtime environment the helper needs. Do not leak the
        // parent process's API keys, custom PATH, or user-specific variables.
        let mut env: Vec<u16> = format!(
            "LOCALAPPDATA={app_local}\0PATH={root}\\System32\0SystemRoot={root}\0TEMP={temp}\0TMP={temp}\0WINDIR={root}\0"
        )
            .encode_utf16()
            .collect();
        env.push(0);
        let cwd: Vec<u16> = system32.as_os_str().encode_wide().chain(Some(0)).collect();
        Ok((env, cwd))
    }

    fn launch_and_run(
        worker_exe: &Path,
        expected_worker_sha256: [u8; 32],
        module: &[u8],
        input: &[u8],
        plan: ResourcePlan,
        is_cancelled: &impl Fn() -> bool,
    ) -> Result<WorkerResult, WorkerError> {
        if is_cancelled() {
            return Err(WorkerError::WorkerCancelled);
        }
        let profile_name = new_appcontainer_profile_name();
        let (sid, profile) = create_appcontainer_profile(profile_name.clone())?;
        let result = launch_in_appcontainer(
            worker_exe,
            expected_worker_sha256,
            module,
            input,
            plan,
            &profile_name,
            &sid,
            is_cancelled,
        );
        drop(sid);
        match (result, profile.delete()) {
            (Ok(result), Ok(())) => Ok(result),
            (Err(run_error), Ok(())) => Err(run_error),
            (Ok(_), Err(cleanup_error)) => Err(cleanup_error),
            (Err(run_error), Err(cleanup_error)) => Err(WorkerError::CleanupFailed(
                run_error.to_string(),
                cleanup_error.to_string(),
            )),
        }
    }

    fn launch_in_appcontainer(
        worker_exe: &Path,
        expected_worker_sha256: [u8; 32],
        module: &[u8],
        input: &[u8],
        plan: ResourcePlan,
        profile_name: &[u16],
        sid: &OwnedSid,
        is_cancelled: &impl Fn() -> bool,
    ) -> Result<WorkerResult, WorkerError> {
        use std::os::windows::ffi::OsStrExt;

        let started = Instant::now();
        if is_cancelled() {
            return Err(WorkerError::WorkerCancelled);
        }
        let appcontainer_root = appcontainer_data_path(sid.0, profile_name)?;
        let staged_worker = stage_worker(worker_exe, sid.0, profile_name, expected_worker_sha256)?;
        let result = (|| -> Result<WorkerResult, WorkerError> {
            let security = SECURITY_CAPABILITIES {
                AppContainerSid: sid.0,
                Capabilities: null_mut(),
                CapabilityCount: 0,
                Reserved: 0,
            };

            let mut sa: windows_sys::Win32::Security::SECURITY_ATTRIBUTES = unsafe { zeroed() };
            sa.nLength = size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32;
            sa.bInheritHandle = 1;
            let mut child_stdin = null_mut();
            let mut parent_stdin = null_mut();
            if unsafe { CreatePipe(&mut child_stdin, &mut parent_stdin, &sa, 64 * 1024) } == 0 {
                return Err(win_error("CreatePipe(stdin)"));
            }
            let child_stdin = OwnedHandle::new(child_stdin, "CreatePipe(stdin)")?;
            let parent_stdin = OwnedHandle::new(parent_stdin, "CreatePipe(stdin)")?;
            let mut parent_stdout = null_mut();
            let mut child_stdout = null_mut();
            if unsafe { CreatePipe(&mut parent_stdout, &mut child_stdout, &sa, 64 * 1024) } == 0 {
                return Err(win_error("CreatePipe(stdout)"));
            }
            let parent_stdout = OwnedHandle::new(parent_stdout, "CreatePipe(stdout)")?;
            let child_stdout = OwnedHandle::new(child_stdout, "CreatePipe(stdout)")?;
            if unsafe { SetHandleInformation(parent_stdin.0, HANDLE_FLAG_INHERIT, 0) } == 0
                || unsafe { SetHandleInformation(parent_stdout.0, HANDLE_FLAG_INHERIT, 0) } == 0
            {
                return Err(win_error("SetHandleInformation"));
            }

            let inherited = [child_stdin.0, child_stdout.0];
            let attributes = make_attribute_list(&security, &inherited)?;
            let mut startup: STARTUPINFOEXW = unsafe { zeroed() };
            startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = child_stdin.0;
            startup.StartupInfo.hStdOutput = child_stdout.0;
            startup.StartupInfo.hStdError = child_stdout.0;
            startup.lpAttributeList = attributes.list.cast();

            let job = OwnedHandle::new(
                unsafe { CreateJobObjectW(null(), null()) },
                "CreateJobObjectW",
            )?;
            configure_job(job.0, plan)?;

            let mut app = staged_worker
                .path()
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<u16>>();
            let mut command = Vec::with_capacity(app.len() + 2);
            command.push('"' as u16);
            command.extend(app.iter().copied().take(app.len().saturating_sub(1)));
            command.extend(['"' as u16, 0]);
            // Keep the application path buffer independent of the command line.
            app.shrink_to_fit();
            let (mut environment, cwd) = make_environment(&appcontainer_root)?;
            let mut pi: PROCESS_INFORMATION = unsafe { zeroed() };
            let created = unsafe {
                CreateProcessW(
                    app.as_ptr(),
                    command.as_mut_ptr(),
                    null(),
                    null(),
                    1,
                    EXTENDED_STARTUPINFO_PRESENT
                        | CREATE_SUSPENDED
                        | CREATE_NO_WINDOW
                        | CREATE_UNICODE_ENVIRONMENT,
                    environment.as_mut_ptr().cast(),
                    cwd.as_ptr(),
                    (&mut startup as *mut STARTUPINFOEXW).cast::<STARTUPINFOW>(),
                    &mut pi,
                )
            };
            if created == 0 {
                return Err(win_error("CreateProcessW(AppContainer worker)"));
            }
            let process = OwnedHandle::new(pi.hProcess, "CreateProcessW(process)")?;
            let thread_handle = OwnedHandle::new(pi.hThread, "CreateProcessW(thread)")?;
            drop(child_stdin);
            drop(child_stdout);
            if unsafe { AssignProcessToJobObject(job.0, process.0) } == 0 {
                unsafe {
                    TerminateProcess(process.0, 1);
                }
                return Err(win_error("AssignProcessToJobObject"));
            }
            let _verified_token = match verify_child_token(process.0, sid.0) {
                Ok(token) => token,
                Err(error) => {
                    unsafe {
                        TerminateProcess(process.0, 1);
                    }
                    return Err(error);
                }
            };

            if is_cancelled() {
                stop_worker_process(job.0, process.0, 130)?;
                return Err(WorkerError::WorkerCancelled);
            }

            let request = make_request(module, input, plan);
            let wait_ms = plan
                .wall_time
                .as_millis()
                .min(u128::from(MAX_POLICY_TIME_MS)) as u32;
            let deadline = Instant::now() + Duration::from_millis(u64::from(wait_ms));
            let job_handle = job.0 as usize;
            let reader = thread::spawn(move || read_bounded_output(parent_stdout, job_handle));
            let writer = thread::spawn(move || write_all_handle(parent_stdin.raw(), &request));
            if unsafe { ResumeThread(thread_handle.0) } == u32::MAX {
                let run_error = win_error("ResumeThread");
                return match cancel_worker_io(job.0, process.0, 1, reader, writer) {
                    Ok(()) => Err(run_error),
                    Err(cleanup_error) => Err(WorkerError::CleanupFailed(
                        run_error.to_string(),
                        cleanup_error.to_string(),
                    )),
                };
            }
            loop {
                if is_cancelled() {
                    return match cancel_worker_io(job.0, process.0, 130, reader, writer) {
                        Ok(()) => Err(WorkerError::WorkerCancelled),
                        Err(cleanup_error) => Err(WorkerError::CleanupFailed(
                            WorkerError::WorkerCancelled.to_string(),
                            cleanup_error.to_string(),
                        )),
                    };
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return match cancel_worker_io(job.0, process.0, 124, reader, writer) {
                        Ok(()) => Err(WorkerError::WorkerTimeout),
                        Err(cleanup_error) => Err(WorkerError::CleanupFailed(
                            WorkerError::WorkerTimeout.to_string(),
                            cleanup_error.to_string(),
                        )),
                    };
                }
                let poll_ms = remaining.min(Duration::from_millis(50)).as_millis().max(1) as u32;
                let wait = unsafe { WaitForSingleObject(process.0, poll_ms) };
                if wait == WAIT_OBJECT_0 {
                    break;
                }
                if wait != 258 {
                    let run_error = win_error("WaitForSingleObject(worker)");
                    return match cancel_worker_io(job.0, process.0, 1, reader, writer) {
                        Ok(()) => Err(run_error),
                        Err(cleanup_error) => Err(WorkerError::CleanupFailed(
                            run_error.to_string(),
                            cleanup_error.to_string(),
                        )),
                    };
                }
            }
            if is_cancelled() {
                let reader_cleanup = cancel_pipe_thread(reader);
                let writer_cleanup = cancel_pipe_thread(writer);
                return match (reader_cleanup, writer_cleanup) {
                    (Ok(()), Ok(())) => Err(WorkerError::WorkerCancelled),
                    (reader, writer) => Err(WorkerError::CleanupFailed(
                        WorkerError::WorkerCancelled.to_string(),
                        [reader.err(), writer.err()]
                            .into_iter()
                            .flatten()
                            .map(|error| error.to_string())
                            .collect::<Vec<_>>()
                            .join("; "),
                    )),
                };
            }
            let output_result = finish_pipe_thread(reader).and_then(|result| result);
            let writer_result = finish_pipe_thread(writer).and_then(|result| result);
            let output = match (output_result, writer_result) {
                (Ok(output), Ok(())) => output,
                (Err(output_error), Ok(())) => return Err(output_error),
                (Ok(_), Err(writer_error)) => return Err(writer_error),
                (Err(output_error), Err(writer_error)) => {
                    return Err(WorkerError::CleanupFailed(
                        output_error.to_string(),
                        writer_error.to_string(),
                    ));
                }
            };
            let mut exit_code = 0_u32;
            if unsafe { GetExitCodeProcess(process.0, &mut exit_code) } == 0 {
                return Err(win_error("GetExitCodeProcess"));
            }
            if exit_code != 0 {
                return Err(WorkerError::WorkerFailed);
            }
            let (stdout, fuel_used) = parse_response(&output)?;
            Ok(WorkerResult {
                stdout,
                fuel_used,
                elapsed: started.elapsed(),
                plan,
            })
        })();
        match (result, staged_worker.cleanup()) {
            (Ok(result), Ok(())) => Ok(result),
            (Err(run_error), Ok(())) => Err(run_error),
            (Ok(_), Err(cleanup_error)) => Err(cleanup_error),
            (Err(run_error), Err(cleanup_error)) => Err(WorkerError::CleanupFailed(
                run_error.to_string(),
                cleanup_error.to_string(),
            )),
        }
    }

    fn make_request(module: &[u8], input: &[u8], plan: ResourcePlan) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(28 + module.len() + input.len());
        bytes.extend_from_slice(b"UOW1");
        bytes.extend_from_slice(&(module.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&(input.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&plan.wasm_memory_bytes.to_le_bytes());
        bytes.extend_from_slice(&plan.output_bytes.to_le_bytes());
        bytes.extend_from_slice(&plan.fuel.to_le_bytes());
        bytes.extend_from_slice(module);
        bytes.extend_from_slice(input);
        bytes
    }

    fn write_all_handle(handle: HANDLE, mut bytes: &[u8]) -> Result<(), WorkerError> {
        while !bytes.is_empty() {
            let count = bytes.len().min(64 * 1024) as u32;
            let mut written = 0_u32;
            if unsafe { WriteFile(handle, bytes.as_ptr(), count, &mut written, null_mut()) } == 0
                || written == 0
            {
                return Err(win_error("WriteFile(worker request)"));
            }
            bytes = &bytes[written as usize..];
        }
        Ok(())
    }

    const PIPE_SHUTDOWN_TIMEOUT_MS: u32 = 2_000;

    fn finish_pipe_thread<T>(worker: thread::JoinHandle<T>) -> Result<T, WorkerError> {
        let thread_handle = worker.as_raw_handle() as HANDLE;
        let wait = unsafe { WaitForSingleObject(thread_handle, PIPE_SHUTDOWN_TIMEOUT_MS) };
        if wait == WAIT_OBJECT_0 {
            return worker.join().map_err(|_| WorkerError::WorkerThread);
        }

        unsafe {
            CancelSynchronousIo(thread_handle);
        }
        if unsafe { WaitForSingleObject(thread_handle, PIPE_SHUTDOWN_TIMEOUT_MS) } == WAIT_OBJECT_0
        {
            worker.join().map_err(|_| WorkerError::WorkerThread)
        } else {
            let error = unsafe { GetLastError() };
            drop(worker);
            Err(WorkerError::WorkerStopFailed("pipe I/O thread", error))
        }
    }

    fn cancel_pipe_thread<T>(worker: thread::JoinHandle<T>) -> Result<(), WorkerError> {
        let thread_handle = worker.as_raw_handle() as HANDLE;
        unsafe {
            CancelSynchronousIo(thread_handle);
        }
        if unsafe { WaitForSingleObject(thread_handle, PIPE_SHUTDOWN_TIMEOUT_MS) } == WAIT_OBJECT_0
        {
            worker.join().map_err(|_| WorkerError::WorkerThread)?;
            Ok(())
        } else {
            let error = unsafe { GetLastError() };
            drop(worker);
            Err(WorkerError::WorkerStopFailed(
                "cancel pipe I/O thread",
                error,
            ))
        }
    }

    fn stop_worker_process(
        job: HANDLE,
        process: HANDLE,
        exit_code: u32,
    ) -> Result<(), WorkerError> {
        if unsafe { windows_sys::Win32::System::JobObjects::TerminateJobObject(job, exit_code) }
            == 0
        {
            // The Job Object is configured kill-on-close and allows one process
            // only. Try terminating the exact process as a bounded fallback.
            if unsafe { TerminateProcess(process, exit_code) } == 0 {
                return Err(WorkerError::WorkerStopFailed(
                    "TerminateJobObject/TerminateProcess",
                    unsafe { GetLastError() },
                ));
            }
        }
        if unsafe { WaitForSingleObject(process, 5_000) } != WAIT_OBJECT_0 {
            return Err(WorkerError::WorkerStopFailed(
                "WaitForSingleObject(worker shutdown)",
                unsafe { GetLastError() },
            ));
        }
        Ok(())
    }

    fn cancel_worker_io(
        job: HANDLE,
        process: HANDLE,
        exit_code: u32,
        reader: thread::JoinHandle<Result<Vec<u8>, WorkerError>>,
        writer: thread::JoinHandle<Result<(), WorkerError>>,
    ) -> Result<(), WorkerError> {
        let mut errors = Vec::new();
        if let Err(error) = stop_worker_process(job, process, exit_code) {
            errors.push(error.to_string());
        }
        if let Err(error) = cancel_pipe_thread(reader) {
            errors.push(error.to_string());
        }
        if let Err(error) = cancel_pipe_thread(writer) {
            errors.push(error.to_string());
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(WorkerError::CleanupFailed(
                "SmartVM worker shutdown".into(),
                errors.join("; "),
            ))
        }
    }

    fn read_bounded_output(handle: OwnedHandle, job: usize) -> Result<Vec<u8>, WorkerError> {
        let handle = handle.0;
        let job = job as HANDLE;
        let mut output = Vec::with_capacity(4096);
        let mut buffer = [0_u8; 16 * 1024];
        loop {
            let mut read = 0_u32;
            let ok = unsafe {
                ReadFile(
                    handle,
                    buffer.as_mut_ptr(),
                    buffer.len() as u32,
                    &mut read,
                    null_mut(),
                )
            };
            if ok == 0 {
                let error = unsafe { GetLastError() };
                if error == ERROR_BROKEN_PIPE {
                    break;
                }
                return Err(WorkerError::Windows("ReadFile(worker response)", error));
            }
            if read == 0 {
                break;
            }
            if output.len().saturating_add(read as usize) > MAX_RESPONSE_BYTES {
                unsafe {
                    windows_sys::Win32::System::JobObjects::TerminateJobObject(job, 1);
                }
                return Err(WorkerError::WorkerOutputTooLarge);
            }
            output.extend_from_slice(&buffer[..read as usize]);
        }
        Ok(output)
    }

    fn parse_response(bytes: &[u8]) -> Result<(Vec<u8>, u64), WorkerError> {
        if bytes.len() < 20 || &bytes[..4] != b"UOR1" {
            return Err(WorkerError::WorkerProtocol);
        }
        let status = u32::from_le_bytes(
            bytes[4..8]
                .try_into()
                .map_err(|_| WorkerError::WorkerProtocol)?,
        );
        let fuel = u64::from_le_bytes(
            bytes[8..16]
                .try_into()
                .map_err(|_| WorkerError::WorkerProtocol)?,
        );
        let output_len = u32::from_le_bytes(
            bytes[16..20]
                .try_into()
                .map_err(|_| WorkerError::WorkerProtocol)?,
        ) as usize;
        if output_len > MAX_OUTPUT_BYTES || bytes.len() != 20 + output_len {
            return Err(WorkerError::WorkerProtocol);
        }
        match status {
            0 => {}
            1 => return Err(WorkerError::WorkerRequestRejected),
            2 => return Err(WorkerError::WorkerModuleRejected),
            3 => return Err(WorkerError::WorkerFuelExhausted),
            4 => return Err(WorkerError::WorkerGuestFailed),
            5 => return Err(WorkerError::WorkerOutputTooLarge),
            _ => return Err(WorkerError::WorkerProtocol),
        }
        Ok((bytes[20..].to_vec(), fuel))
    }

    #[cfg(test)]
    mod response_tests {
        use super::parse_response;

        fn status_frame(status: u32) -> Vec<u8> {
            let mut bytes = b"UOR1".to_vec();
            bytes.extend_from_slice(&status.to_le_bytes());
            bytes.extend_from_slice(&0_u64.to_le_bytes());
            bytes.extend_from_slice(&0_u32.to_le_bytes());
            bytes
        }

        #[test]
        fn worker_failure_statuses_remain_specific_and_safe() {
            for (status, expected) in [
                (1, "SmartVM worker rejected the bounded request"),
                (
                    2,
                    "SmartVM rejected the WebAssembly module before execution",
                ),
                (3, "SmartVM guest instruction fuel was exhausted"),
                (4, "SmartVM WASI guest trapped or returned an error"),
                (5, "SmartVM worker exceeded its output cap"),
            ] {
                let error = parse_response(&status_frame(status)).unwrap_err();
                assert_eq!(error.to_string(), expected);
            }
        }

        #[test]
        fn unknown_worker_status_fails_as_protocol_error() {
            let error = parse_response(&status_frame(99)).unwrap_err();
            assert_eq!(
                error.to_string(),
                "SmartVM worker returned an invalid protocol frame"
            );
        }
    }
}

#[cfg(windows)]
pub use windows::{
    current_capacity, run_isolated, run_isolated_cancellable, WorkerError, WorkerResult,
};

#[cfg(not(windows))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkerError {
    UnsupportedPlatform,
}

#[cfg(not(windows))]
impl std::fmt::Display for WorkerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SmartVM AppContainer backend requires Windows")
    }
}

#[cfg(not(windows))]
impl std::error::Error for WorkerError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    static WINDOWS_WORKER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn snapshot(total: u64, available: u64, commit: u64) -> CapacitySnapshot {
        CapacitySnapshot {
            total_physical_bytes: total,
            available_physical_bytes: available,
            available_commit_bytes: commit,
            available_cpu_basis_points: 10_000,
        }
    }

    #[test]
    fn rejects_when_memory_or_commit_headroom_is_low() {
        assert!(matches!(
            select_resource_plan(snapshot(8 * 1024 * MIB, 600 * MIB, 8 * 1024 * MIB)),
            Err(AdmissionError::InsufficientHeadroom { .. })
        ));
        assert!(matches!(
            select_resource_plan(snapshot(8 * 1024 * MIB, 4 * 1024 * MIB, 700 * MIB)),
            Err(AdmissionError::InsufficientHeadroom { .. })
        ));
    }

    #[test]
    fn selects_smaller_limits_on_constrained_hosts() {
        let low = select_resource_plan(snapshot(4 * 1024 * MIB, 1_000 * MIB, 2_000 * MIB)).unwrap();
        let high =
            select_resource_plan(snapshot(32 * 1024 * MIB, 12 * 1024 * MIB, 20 * 1024 * MIB))
                .unwrap();
        assert!(low.process_commit_bytes <= high.process_commit_bytes);
        assert!(low.wasm_memory_bytes <= high.wasm_memory_bytes);
        assert!(low.fuel <= high.fuel);
        assert_eq!(high.cpu_rate_basis_points, 1_000);
        assert!(high.process_commit_bytes <= MAX_WORKER_COMMIT);
    }

    #[test]
    fn worker_cpu_cap_tracks_measured_headroom_and_preserves_host_reserve() {
        let mut moderate = snapshot(8 * 1024 * MIB, 4 * 1024 * MIB, 8 * 1024 * MIB);
        moderate.available_cpu_basis_points = 1_500;
        let moderate_plan = select_resource_plan(moderate).unwrap();
        assert_eq!(moderate_plan.cpu_rate_basis_points, 500);

        let mut idle = moderate;
        idle.available_cpu_basis_points = 10_000;
        let idle_plan = select_resource_plan(idle).unwrap();
        assert_eq!(
            idle_plan.cpu_rate_basis_points,
            MAX_WORKER_CPU_RATE_BASIS_POINTS
        );
    }

    #[test]
    fn worker_is_deferred_when_cpu_headroom_cannot_preserve_both_reserves() {
        let mut busy = snapshot(8 * 1024 * MIB, 4 * 1024 * MIB, 8 * 1024 * MIB);
        busy.available_cpu_basis_points =
            HOST_CPU_RESERVE_BASIS_POINTS + MIN_WORKER_CPU_RATE_BASIS_POINTS - 1;
        assert!(matches!(
            select_resource_plan(busy),
            Err(AdmissionError::InsufficientCpuHeadroom { .. })
        ));

        busy.available_cpu_basis_points = 10_001;
        assert_eq!(
            select_resource_plan(busy),
            Err(AdmissionError::InvalidCapacity)
        );
    }

    #[test]
    fn windows_cpu_time_delta_uses_idle_capacity_and_fails_closed_on_bad_samples() {
        assert_eq!(
            cpu_idle_basis_points_for_groups(&[((1_000, 2_000, 1_000), (1_800, 5_000, 2_000))]),
            Some(2_000)
        );
        assert_eq!(
            cpu_idle_basis_points_for_groups(&[((0, 0, 0), (0, 0, 0))]),
            None
        );
        assert_eq!(
            cpu_idle_basis_points_for_groups(&[((10, 10, 10), (9, 20, 20))]),
            None
        );
        assert_eq!(
            cpu_idle_basis_points_for_groups(&[((0, 0, 0), (20, 10, 0))]),
            None
        );
    }

    #[test]
    fn multi_group_cpu_samples_are_combined_by_cpu_time_not_group_average() {
        let samples = [((0, 0, 0), (800, 900, 100)), ((0, 0, 0), (100, 400, 100))];
        // Group A contributes 800/1,000 idle ticks; group B contributes
        // 100/500. Weighting by CPU-time yields 60%, not the unweighted 50%.
        assert_eq!(cpu_idle_basis_points_for_groups(&samples), Some(6_000));
        assert_eq!(cpu_idle_basis_points_for_groups(&[]), None);
        assert_eq!(
            cpu_idle_basis_points_for_groups(&[samples[0], ((10, 10, 10), (9, 20, 20)),]),
            None,
            "one malformed group sample invalidates the aggregate"
        );
    }

    #[test]
    fn accounts_for_current_model_usage_once_as_os_headroom() {
        let with_resident_model = snapshot(24 * 1024 * MIB, 4 * 1024 * MIB, 10 * 1024 * MIB);
        let plan = select_resource_plan(with_resident_model).unwrap();
        assert_eq!(plan.process_commit_bytes, MAX_WORKER_COMMIT);
    }

    #[test]
    fn invalid_capacity_fails_closed() {
        assert_eq!(
            select_resource_plan(snapshot(0, 4 * MIB, 4 * MIB)),
            Err(AdmissionError::InvalidCapacity)
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_capacity_probe_returns_bounded_cpu_and_memory_measurements() {
        let capacity = current_capacity().unwrap();
        assert!(capacity.total_physical_bytes > 0);
        assert!(capacity.available_physical_bytes > 0);
        assert!(capacity.available_commit_bytes > 0);
        assert!(capacity.available_cpu_basis_points <= 10_000);
    }

    #[cfg(windows)]
    #[test]
    fn windows_worker_runs_under_verified_appcontainer_and_job_limits() {
        let _test_lease = WINDOWS_WORKER_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let test_exe = std::env::current_exe().unwrap();
        let worker = test_exe
            .parent()
            .and_then(|deps| deps.parent())
            .unwrap()
            .join("unoone-smartvm-worker.exe");
        assert!(
            worker.is_file(),
            "build the worker binary before this integration test"
        );
        let wasm = wat::parse_str(
            r#"(module
              (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
              (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
              (memory (export "memory") 1 1)
              (func (export "_start")
                (local $count i32)
                (i32.store (i32.const 0) (i32.const 128))
                (i32.store (i32.const 4) (i32.const 64))
                (drop (call $read (i32.const 0) (i32.const 0) (i32.const 1) (i32.const 8)))
                (local.set $count (i32.load (i32.const 8)))
                (i32.store (i32.const 16) (i32.const 128))
                (i32.store (i32.const 20) (local.get $count))
                (drop (call $write (i32.const 1) (i32.const 16) (i32.const 1) (i32.const 24))))
            )"#,
        )
        .unwrap();
        use sha2::Digest;
        let worker_hash = sha2::Sha256::digest(std::fs::read(&worker).unwrap()).into();
        let result =
            run_isolated(&worker, worker_hash, &wasm, b"SmartVM isolated pipe passed").unwrap();
        assert_eq!(result.stdout, b"SmartVM isolated pipe passed");
        assert!(result.fuel_used > 0);
        assert!(result.elapsed < MAX_WALL_TIME);
        assert!(result.plan.process_commit_bytes <= MAX_WORKER_COMMIT);
    }

    #[cfg(windows)]
    #[test]
    fn windows_worker_computes_and_returns_42_in_verified_appcontainer() {
        let _test_lease = WINDOWS_WORKER_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let test_exe = std::env::current_exe().unwrap();
        let worker = test_exe
            .parent()
            .and_then(|deps| deps.parent())
            .unwrap()
            .join("unoone-smartvm-worker.exe");
        assert!(
            worker.is_file(),
            "build the worker binary before this integration test"
        );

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
        .unwrap();

        use sha2::Digest;
        let worker_hash = sha2::Sha256::digest(std::fs::read(&worker).unwrap()).into();
        let result = run_isolated(&worker, worker_hash, &wasm, b"").unwrap();
        assert_eq!(result.stdout, b"42\n");
        assert!(result.fuel_used > 0);
        assert!(result.elapsed < MAX_WALL_TIME);
        assert!(result.plan.process_commit_bytes <= MAX_WORKER_COMMIT);
        assert!(result.plan.wasm_memory_bytes <= MAX_WASM_LINEAR_MEMORY);
    }

    #[cfg(windows)]
    #[test]
    fn windows_worker_cancellation_terminates_the_running_job_promptly() {
        let _test_lease = WINDOWS_WORKER_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let test_exe = std::env::current_exe().unwrap();
        let worker = test_exe
            .parent()
            .and_then(|deps| deps.parent())
            .unwrap()
            .join("unoone-smartvm-worker.exe");
        assert!(
            worker.is_file(),
            "build the worker binary before this integration test"
        );

        let wasm = wat::parse_str(
            r#"(module
              (func (export "_start")
                (loop $forever (br $forever))))"#,
        )
        .unwrap();
        use sha2::Digest;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Instant;

        let worker_hash = sha2::Sha256::digest(std::fs::read(&worker).unwrap()).into();
        let checks = AtomicUsize::new(0);
        let started = Instant::now();
        let result = run_isolated_cancellable(&worker, worker_hash, &wasm, b"", || {
            checks.fetch_add(1, Ordering::SeqCst) + 1 >= 8
                || started.elapsed() >= Duration::from_secs(4)
        });

        assert!(matches!(result, Err(WorkerError::WorkerCancelled)));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "cancellation must stop the worker before the 25-second execution limit"
        );
        assert!(
            checks.load(Ordering::SeqCst) >= 8,
            "cancellation must reach the active wait loop"
        );
    }
}
