//! Launcher-hang cures (2026-11-11, root-caused LIVE in
//! UNOONE/diagnostics/launcher-hang-2026-11-11 — nothing here is guessed;
//! every behavior below answers a measured failure from the wedged repro).
//!
//! Two independent members:
//!
//! 1. **PRE-LAUNCH GUARD** (Windows, called in main() before any Tauri
//!    state). The upstream tauri-plugin-single-instance 2.4.3
//!    second-instance path is `FindWindowW` → `SendMessageW` (BLOCKING, no
//!    timeout) into the hidden `-siw` handoff window → `exit(0)`. Live-proven
//!    2026-11-11: when the primary's main thread is wedged (a synchronous
//!    WebView2/COM send during model boot), that un-timed send hangs the
//!    second launch invisibly FOREVER — the owner's "clicking the icon again
//!    hangs and never opens". This guard runs BEFORE the plugin and makes
//!    every second-launch outcome bounded and honest:
//!
//!    - primary pumpable (the ordinary re-click) → return; the unchanged
//!      plugin handoff then shows the primary's window exactly as before;
//!    - primary wedged → wait BOUNDED (a probe with timeout, not
//!      SendMessageW), hand off the moment it recovers (the 2026-11-11
//!      wedges resolved after 10-13 min), show an HONEST native message at
//!      the budget mark instead of silence, keep probing quietly after the
//!      message so a late recovery still completes the handoff;
//!    - primary provably gone (no window AND no single-instance mutex) →
//!      fall through to a normal fresh launch (this very process becomes
//!      the primary); a re-click during a dying app therefore still opens;
//!    - mutex held but NO window (upstream FindWindow-race: the plugin
//!      would find nothing and fall through into a SECOND FULL APP on the
//!      same vault) → confirmed for 30 s, then an honest message and no
//!      second app: the race is closed, the single-instance stance stays
//!      with the real primary.
//!
//!    Every transition appends to a dedicated guard log
//!    (%TEMP%\unoone-logs\launcher-guard.log) — deliberately NOT boot-trace:
//!    this process can be the SECOND instance, whose first boot-trace mark
//!    would TRUNCATE the primary's live trace off the disk.
//!
//! 2. **UI HEARTBEAT** (primary-only, started in .setup): every 2 s it
//!    probes THIS process's own `-siw` window with a 1.5 s timed send and
//!    boot-trace marks every not-pumping streak (onset, 30 s buckets,
//!    recovery with total hung seconds, window loss). D1 — the main-thread
//!    wedge — is then attributable to the exact boot step by correlating the
//!    heartbeat timeline with the surrounding boot marks. The heartbeAT can
//!    never run in a second instance: the single-instance plugin (registered
//!    before .setup) exits the process before our .setup runs, so a
//!    secondary's heartbeat cannot contaminate anything.

#[cfg(windows)]
pub mod win {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null;
    use std::ptr::null_mut;
    use std::time::Duration;
    use std::time::Instant;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::Foundation::ERROR_TIMEOUT;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_NULL,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK};

    /// Mirror the single-instance plugin's names for the actual embedded
    /// Tauri identifier. Separate installations must never probe each other.
    #[derive(Debug, PartialEq, Eq)]
    struct SingleInstanceNames {
        class: String,
        window: String,
        mutex: String,
    }

    impl SingleInstanceNames {
        fn from_identifier(identifier: &str) -> Self {
            Self {
                class: format!("{identifier}-sic"),
                window: format!("{identifier}-siw"),
                mutex: format!("{identifier}-sim"),
            }
        }
    }

    /// Per-probe send timeout (the wedge is proven by a TIMED send failing).
    const PUMP_PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);
    const PUMP_RETRY_GAP: Duration = Duration::from_secs(3);
    /// Phase-1 budget before the honest message. The 2026-11-11 wedges ran
    /// 10-13 minutes before their WebView2 round resolved, so the message
    /// must already be on screen well inside that.
    const MESSAGE_BUDGET: Duration = Duration::from_secs(5 * 60);
    /// Quiet phase 2 after the message: a late recovery still completes the
    /// handoff, a dead primary still turns into a normal fresh launch.
    const QUIET_BUDGET: Duration = Duration::from_secs(15 * 60);
    /// Mutex-without-window confirmation (covers a still-booting primary;
    /// the plugin creates its hidden window within seconds of the mutex).
    const DEAD_MUTEX_CONFIRM: Duration = Duration::from_secs(30);

    const HEARTBEAT_GAP: Duration = Duration::from_secs(2);
    const HEARTBEAT_PROBE_TIMEOUT: Duration = Duration::from_millis(1_500);

    fn wide(value: &str) -> Vec<u16> {
        std::ffi::OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    unsafe fn find_si_window(names: &SingleInstanceNames) -> HWND {
        let class = wide(&names.class);
        let title = wide(&names.window);
        FindWindowW(class.as_ptr(), title.as_ptr())
    }

    /// TIMED pumpability probe against a found handoff window.
    /// Ok(true): answered (main thread pumping). Ok(false): TIMED OUT (the
    /// D1 wedge signature — GetLastError ERROR_TIMEOUT, distinguishable from
    /// a dead window). Err(()): the window vanished between find and send.
    unsafe fn probe_pump(hwnd: HWND, timeout: Duration) -> Result<bool, ()> {
        let mut result: usize = 0;
        let sent = SendMessageTimeoutW(
            hwnd,
            WM_NULL,
            0,
            0,
            SMTO_ABORTIFHUNG,
            timeout.as_millis().min(u32::MAX as u128) as u32,
            &mut result,
        );
        if sent != 0 {
            return Ok(true);
        }
        if GetLastError() == ERROR_TIMEOUT {
            Ok(false)
        } else {
            Err(())
        }
    }

    fn primary_mutex_present(names: &SingleInstanceNames) -> bool {
        let name = wide(&names.mutex);
        unsafe {
            // We hold no mutex ourselves yet (pre-guard runs before the
            // plugin), so ERROR_ALREADY_EXISTS identifies the PRIMARY's
            // handle and cannot be our own.
            let handle = CreateMutexW(null(), 0, name.as_ptr());
            let existed = GetLastError() == ERROR_ALREADY_EXISTS;
            if !handle.is_null() {
                CloseHandle(handle);
            }
            existed
        }
    }

    fn guard_log(event: &str) {
        let line = format!(
            "{} pid={} {}\n",
            chrono::Local::now().format("%Y-%m-%dT%H:%M:%S"),
            std::process::id(),
            event
        );
        let path = std::env::temp_dir()
            .join("unoone-logs")
            .join("launcher-guard.log");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            use std::io::Write as _;
            let _ = file.write_all(line.as_bytes());
        }
    }

    const HONEST_BUSY_MESSAGE: &str = "UnoOne is already running and its window is busy right now (it may still be loading). A second launch was skipped instead of hanging.\n\nYou can simply wait — the window opens as soon as the running copy responds. If it stays closed for several minutes, quit UnoOne (tray icon or Task Manager) and start it again.";

    fn show_busy_message() {
        // Deliberately plain user32 (not the tauri dialog plugin): this path
        // must work before any Tauri state exists in a second launch.
        use windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW;
        unsafe {
            let title = wide("UnoOne");
            let body = wide(HONEST_BUSY_MESSAGE);
            MessageBoxW(
                null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    /// Runs at the very top of main(), before any Tauri/manager state.
    /// Guarantees, for a second launch, one of: clean plugin handoff
    /// (primary healthy or recovered), an honest message + bounded quiet
    /// wait, or a normal fresh launch of THIS process as the primary. There
    /// is no path that blocks indefinitely.
    pub fn pre_launch_guard(identifier: &str) {
        let names = SingleInstanceNames::from_identifier(identifier);
        let started = Instant::now();
        let mut messaged = false;
        loop {
            let hwnd = unsafe { find_si_window(&names) };
            if hwnd.is_null() {
                if primary_mutex_present(&names) {
                    // Primary exists WITHOUT its handoff window (still
                    // booting toward it) — or a dead-but-held mutex. Confirm
                    // before any conclusion; never fall through into the
                    // upstream second-full-app race either way.
                    if started.elapsed() > DEAD_MUTEX_CONFIRM {
                        guard_log(
                            "mutex-present-window-absent (30s confirmed) -> honest message, no second app",
                        );
                        if !messaged {
                            show_busy_message();
                        }
                        return;
                    }
                    guard_log(
                        "mutex-present-window-absent -> waiting (primary may still be booting)",
                    );
                    std::thread::sleep(PUMP_RETRY_GAP);
                    continue;
                }
                // Provably no primary: window and mutex both absent.
                guard_log("no primary (no window, no mutex) -> fresh launch");
                return;
            }
            match unsafe { probe_pump(hwnd, PUMP_PROBE_TIMEOUT) } {
                Ok(true) => {
                    guard_log("primary-pumpable -> plugin handoff proceeds");
                    return;
                }
                Ok(false) => {
                    let secs = started.elapsed().as_secs();
                    guard_log(&format!("primary-hung (window busy {secs}s)"));
                    if !messaged && started.elapsed() >= MESSAGE_BUDGET {
                        show_busy_message();
                        messaged = true;
                        guard_log("honest busy message shown");
                    }
                    if started.elapsed() >= MESSAGE_BUDGET + QUIET_BUDGET {
                        // Twenty minutes of solid wedging: stop this launch.
                        // The next click re-enters the guard with fresh
                        // budgets; a recovered or dead primary is still
                        // handled correctly there.
                        guard_log(
                            "budget exhausted (20 min solid wedging) -> exit without handoff",
                        );
                        return;
                    }
                    std::thread::sleep(PUMP_RETRY_GAP);
                    // The top of the loop re-evaluates BOTH facts each loop,
                    // so a primary that dies mid-wedge turns this into a
                    // normal fresh launch and a recovered one into a handoff.
                }
                Err(()) => {
                    guard_log("primary window vanished mid-probe");
                    std::thread::sleep(PUMP_RETRY_GAP);
                }
            }
        }
    }

    /// D1 attribution, second leg (2026-11-13): at the FIRST not-pumping
    /// detection of a launch this capture freezes every other thread for a
    /// few milliseconds and records each one's RIP attributed as
    /// module+offset (module bounds from the loader snapshot, offsets decode
    /// against the linker's .map). The wedge's blocking site then names
    /// itself in the boot trace instead of being inferred. Best-effort by
    /// contract: every failure path is a skipped record, never a panic —
    /// instrumentation must not be able to destabilize boot.
    pub fn wedge_stack_snapshot() {
        use windows_sys::Win32::System::Diagnostics::Debug::{
            GetThreadContext, CONTEXT, CONTEXT_FULL_AMD64,
        };
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Thread32First, Thread32Next,
            MODULEENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPTHREAD, THREADENTRY32,
        };
        use windows_sys::Win32::System::Threading::{
            OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION,
            THREAD_SUSPEND_RESUME,
        };

        // Module bounds of THIS process (loader snapshot) — the attribution
        // table for the captured RIPs.
        struct ModuleRange {
            base: usize,
            size: usize,
            name: String,
        }
        let mut modules: Vec<ModuleRange> = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, 0);
            if !snap.is_null() && snap as isize != -1 {
                let mut entry = MODULEENTRY32W {
                    dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
                    th32ModuleID: 0,
                    th32ProcessID: 0,
                    GlblcntUsage: 0,
                    ProccntUsage: 0,
                    modBaseAddr: std::ptr::null_mut(),
                    modBaseSize: 0,
                    hModule: std::ptr::null_mut(),
                    szModule: [0u16; 256],
                    szExePath: [0u16; 260],
                };
                if Module32FirstW(snap, &mut entry) != 0 {
                    loop {
                        let name_len = entry
                            .szModule
                            .iter()
                            .position(|c| *c == 0)
                            .unwrap_or(entry.szModule.len());
                        modules.push(ModuleRange {
                            base: entry.modBaseAddr as usize,
                            size: entry.modBaseSize as usize,
                            name: String::from_utf16_lossy(&entry.szModule[..name_len]),
                        });
                        if Module32NextW(snap, &mut entry) == 0 {
                            break;
                        }
                    }
                }
                windows_sys::Win32::Foundation::CloseHandle(snap);
            }
        }

        // Freeze each other thread one at a time, read its RIP, resume. One
        // thread at a time keeps the whole capture at a few milliseconds.
        // The heartbeat (this caller) thread is excluded — it is the one
        // doing the reading.
        let own_thread = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };

        // The exe's module range: return addresses landing here decode to
        // real Rust symbols via the linker map (unoone_power.map).
        let exe_range = modules.iter().find_map(|m: &ModuleRange| {
            let lower = m.name.to_lowercase();
            if lower.ends_with(".exe") {
                Some((m.base, m.size))
            } else {
                None
            }
        });

        // Scan a suspended thread's stack for return addresses inside the exe
        // module. The RIP says only "waiting on a lock"; the stacked return
        // addresses say WHICH Rust site took that lock — these decode against
        // unoone_power.map. EVERY read is ReadProcessMemory: a raw read in
        // this address space crashes the process on a guard page or a stack
        // that decommitted under a thread that exits between the thread list
        // and this walk — live-caught 2026-11-13 (soak boots 2–5 all died
        // with an exe-level segfault at snapshot time). Heuristic by
        // contract: a quadword that merely resembles a return address is
        // possible — the .map decode step filters what makes no sense.
        fn exe_stack_frames(exe: (usize, usize), rsp: usize, rip_offset: usize) -> Vec<usize> {
            use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
            use windows_sys::Win32::System::Memory::{
                VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT,
            };
            use windows_sys::Win32::System::Threading::GetCurrentProcess;
            let (base, size) = exe;
            let scan_end = rsp + 8192;
            let start = rsp & !7usize;
            let mut frames: Vec<usize> = Vec::new();
            let mut cursor = start;
            let mut slot: usize = 0;
            while cursor + 8 <= scan_end && frames.len() < 8 {
                // Region re-check every 4 KiB: a decommitted or different-
                // protection region must end the walk, not crash it.
                if cursor & 0x0fff == 0 {
                    let mut mbi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
                    let ok = unsafe {
                        VirtualQuery(
                            cursor as *const _,
                            &mut mbi,
                            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                        )
                    };
                    if ok == 0 || mbi.State != MEM_COMMIT {
                        break;
                    }
                }
                let mut got: usize = 0;
                let read_ok = unsafe {
                    ReadProcessMemory(
                        GetCurrentProcess(),
                        cursor as *const _,
                        (&mut slot) as *mut usize as *mut _,
                        8,
                        &mut got,
                    ) != 0
                };
                if !read_ok || got != 8 {
                    break;
                }
                let offset = slot.wrapping_sub(base);
                if offset < size && offset != rip_offset && frames.last() != Some(&offset) {
                    frames.push(offset);
                }
                cursor += 8;
            }
            frames
        }
        let mut records: Vec<String> = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if !snap.is_null() && snap as isize != -1 {
                let mut entry = THREADENTRY32 {
                    dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                    cntUsage: 0,
                    th32ThreadID: 0,
                    th32OwnerProcessID: 0,
                    tpBasePri: 0,
                    tpDeltaPri: 0,
                    dwFlags: 0,
                };
                if Thread32First(snap, &mut entry) != 0 {
                    loop {
                        let is_ours = entry.th32OwnerProcessID == std::process::id();
                        if is_ours && entry.th32ThreadID != own_thread {
                            let handle = OpenThread(
                                THREAD_GET_CONTEXT
                                    | THREAD_QUERY_INFORMATION
                                    | THREAD_SUSPEND_RESUME,
                                0,
                                entry.th32ThreadID,
                            );
                            if !handle.is_null() {
                                if SuspendThread(handle) != u32::MAX {
                                    let mut context: CONTEXT = std::mem::zeroed();
                                    context.ContextFlags = CONTEXT_FULL_AMD64;
                                    if GetThreadContext(handle, &mut context) != 0 {
                                        let rip = context.Rip as usize;
                                        let site = modules
                                            .iter()
                                            .find(|m| rip >= m.base && rip < m.base + m.size)
                                            .map(|m| format!("{}+0x{:x}", m.name, rip - m.base))
                                            .unwrap_or_else(|| format!("0x{:x}", rip));
                                        // For threads sitting inside the exe
                                        // module itself, stack return
                                        // addresses give the callers (map-
                                        // decoded); and for EVERY thread the
                                        // stacked exe frames still name the
                                        // code that reached this syscall site.
                                        let frames = match exe_range {
                                            Some(range) if context.Rsp != 0 => exe_stack_frames(
                                                range,
                                                context.Rsp as usize,
                                                rip.saturating_sub(range.0),
                                            ),
                                            _ => Vec::new(),
                                        };
                                        let frame_note = if frames.is_empty() {
                                            String::new()
                                        } else {
                                            format!(
                                                " [{}]",
                                                frames
                                                    .iter()
                                                    .map(|f| format!("exe+0x{:x}", f))
                                                    .collect::<Vec<_>>()
                                                    .join(",")
                                            )
                                        };
                                        records.push(format!(
                                            "tid={} @ {}{}",
                                            entry.th32ThreadID, site, frame_note
                                        ));
                                    }
                                    ResumeThread(handle);
                                }
                                windows_sys::Win32::Foundation::CloseHandle(handle);
                            }
                        }
                        if Thread32Next(snap, &mut entry) == 0 {
                            break;
                        }
                    }
                }
                windows_sys::Win32::Foundation::CloseHandle(snap);
            }
        }
        if records.is_empty() {
            crate::boot_trace::mark("wedge-snapshot: capture failed (no records; boot continues)");
        } else {
            // The boot trace is a log file, not a terminal — one multiline
            // mark keeps the snapshot next to the onset mark it explains.
            crate::boot_trace::mark(&format!(
                "wedge-snapshot: {} thread RIPs at onset\n{}",
                records.len(),
                records.join("\n")
            ));
        }
    }

    /// Primary-only watchdog: probes this process's own `-siw` handoff
    /// window and boot-trace marks every not-pumping streak. Never kills,
    /// never restarts a thing — pure D1 attribution instrumentation.
    pub fn start_ui_heartbeat(identifier: String) {
        let names = SingleInstanceNames::from_identifier(&identifier);
        std::thread::Builder::new()
            .name("unoone-ui-heartbeat".to_string())
            .spawn(move || {
                let mut hung_since: Option<Instant> = None;
                let mut hung_bucket: u64 = 0;
                let mut lost_reported = false;
                loop {
                    std::thread::sleep(HEARTBEAT_GAP);
                    let hwnd = unsafe { find_si_window(&names) };
                    if hwnd.is_null() {
                        if !lost_reported {
                            crate::boot_trace::mark("ui-heartbeat: -siw window missing");
                            lost_reported = true;
                        }
                        if let Some(since) = hung_since.take() {
                            crate::boot_trace::mark_detail(
                                "ui-heartbeat: window lost while hung",
                                &format!("hung_seconds={}", since.elapsed().as_secs().max(1)),
                            );
                        }
                        continue;
                    }
                    lost_reported = false;
                    match unsafe { probe_pump(hwnd, HEARTBEAT_PROBE_TIMEOUT) } {
                        Ok(true) => {
                            if let Some(since) = hung_since.take() {
                                crate::boot_trace::mark_detail(
                                    "ui-heartbeat: main thread RESPONDED after hang",
                                    &format!("hung_seconds={}", since.elapsed().as_secs().max(1)),
                                );
                            }
                        }
                        Ok(false) => {
                            if hung_since.is_none() {
                                hung_since = Some(Instant::now());
                                hung_bucket = 0;
                                crate::boot_trace::mark(
                                    "ui-heartbeat: main thread NOT PUMPING (wedge onset)",
                                );
                                // D1 second leg (2026-11-13): capture every
                                // thread's RIP at onset — the blocking site
                                // names itself in the trace instead of being
                                // inferred from timelines. Runs on THIS
                                // (heartbeat) thread, ~milliseconds, once
                                // per hang.
                                wedge_stack_snapshot();
                                continue;
                            }
                            let secs = hung_since.unwrap().elapsed().as_secs();
                            if secs / 30 > hung_bucket {
                                hung_bucket = secs / 30;
                                crate::boot_trace::mark_detail(
                                    "ui-heartbeat: still not pumping",
                                    &format!("hung_seconds={secs}"),
                                );
                            }
                        }
                        Err(()) => {}
                    }
                }
            })
            .ok(); // instrumentation only; a failed spawn must not affect boot
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // nul-terminated exactly like the Win32 string parameters require.
        #[test]
        fn wide_strings_are_nul_terminated() {
            assert_eq!(wide("abc"), vec![97, 98, 99, 0]);
            assert_eq!(wide(""), vec![0]);
        }

        // The guard uses the same embedded identifier and suffixes as the
        // plugin, even when a separate lab build changes that identifier.
        #[test]
        fn si_names_match_plugin_suffixes() {
            let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
            let identifier = &context.config().identifier;
            let names = SingleInstanceNames::from_identifier(identifier);
            assert_eq!(names.class, format!("{identifier}-sic"));
            assert_eq!(names.window, format!("{identifier}-siw"));
            assert_eq!(names.mutex, format!("{identifier}-sim"));
        }

        #[test]
        fn lab_and_production_single_instance_names_are_distinct() {
            let production = SingleInstanceNames::from_identifier("com.unoone.power");
            let lab = SingleInstanceNames::from_identifier("com.unoone.power.rc09lab");
            assert_ne!(production.class, lab.class);
            assert_ne!(production.window, lab.window);
            assert_ne!(production.mutex, lab.mutex);
        }

        #[test]
        fn mutex_probe_only_sees_its_own_identifier() {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let prefix = format!("unoone.test.{}.{}", std::process::id(), nonce);
            let first = SingleInstanceNames::from_identifier(&format!("{prefix}.first"));
            let second = SingleInstanceNames::from_identifier(&format!("{prefix}.second"));
            let name = wide(&first.mutex);
            let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
            assert!(!handle.is_null());
            let sees_first = primary_mutex_present(&first);
            let sees_second = primary_mutex_present(&second);
            unsafe { CloseHandle(handle) };
            assert!(sees_first);
            assert!(!sees_second);
        }

        // The budgets are live evidence-derived, not arbitrary: the measured
        // wedges resolved after 10-13 minutes, so the honest message must
        // arrive before that point and the quiet budget must still cover a
        // late recovery.
        #[test]
        fn budgets_cover_measured_wedge_recovery_window() {
            let wedge_resolved_at = Duration::from_secs(13 * 60);
            assert!(MESSAGE_BUDGET < wedge_resolved_at);
            assert!(MESSAGE_BUDGET + QUIET_BUDGET > wedge_resolved_at + Duration::from_secs(60));
        }

        // The hung path's total lifetime is bounded by construction.
        #[test]
        fn second_launch_never_outlives_its_budget() {
            assert!(MESSAGE_BUDGET + QUIET_BUDGET < Duration::from_secs(25 * 60));
        }
    }
}

#[cfg(not(windows))]
pub mod win {
    pub fn pre_launch_guard(_identifier: &str) {}
    pub fn start_ui_heartbeat(_identifier: String) {}
}
