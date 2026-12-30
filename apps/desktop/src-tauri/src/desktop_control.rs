#![allow(dead_code)]
// UnoOne Power — Desktop Computer Use (OS-level control lane)
//
// Brief 2026-11-02 (owner: "forget the browser — can't UnoOne play games
// available in my system, like solitaire, chess etc."): the browser lane's
// synthetic DOM clicks AND trusted CDP input clicks were both proven ignored
// by isTrusted-gated game sites (playtictactoe.org, 2026-11-02 probes), but
// REAL OS input events (SendInput) are trusted everywhere — they are
// indistinguishable from a human at the keyboard. This module is the OS leg:
//
//   read state  — EnumWindows (open windows + rects), the `screenshots`
//                 crate (region PNG of a window or the whole screen), and
//                 the local Gemma mmproj (OCR / spatial description to TEXT,
//                 the only form harness tool results can carry)
//   act         — SendInput mouse (click, double-click, drag, scroll) and
//                 keyboard (unicode text, named keys, ctrl/alt/shift chords)
//
// The harness tool wrapper (DesktopControlTool) lives in harness_bridge.rs —
// the same seam as DesktopBrowserTool — because it needs the harness types
// (ToolManifest, ToolOutput, safety_review). Everything here is free logic,
// unit-testable without a window or a model (the SendInput functions are
// deliberately not called in tests).
//
// Capability boundary (kept honest on purpose): this lane can look at the
// screen and inject input. It CANNOT read another process's UI tree, cannot
// elevate itself, and every act still passes the full-access harness
// pipeline (validate → authorize → confirm → budget → sandbox → execute →
// verify) with the JSONL audit trail — there is no bypass of the harness.

use base64::Engine;
use tauri::Manager;

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
#[cfg(windows)]
use windows_sys::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
#[cfg(windows)]
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
#[cfg(windows)]
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEINPUT, VK_MENU,
};
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::ShellExecuteW;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, PostMessageW, SetForegroundWindow, ShowWindow, WindowFromPoint, GA_ROOT,
    GWL_EXSTYLE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SW_RESTORE, WM_CLOSE,
};

#[cfg(windows)]
use windows::core::GUID;
#[cfg(windows)]
use windows::Win32::Foundation::HWND as WindowsHwnd;
#[cfg(windows)]
use windows::Win32::System::Com::StructuredStorage::PropVariantToString;
#[cfg(windows)]
use windows::Win32::UI::Shell::PropertiesSystem::{
    IPropertyStore, SHGetPropertyStoreForWindow, PROPERTYKEY,
};

/// One visible top-level window as the model sees it: title + on-screen
/// pixel rect. Coordinates are physical screen pixels — the same space
/// SendInput's absolute coordinates work in, so the model can aim clicks
/// straight from this output.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowInfo {
    pub title: String,
    /// Stable for the lifetime of the native window. Titles can change when
    /// Windows Terminal attaches a shell, so title is a display label only.
    pub window_id: u64,
    /// Process identity retained for launch/readback diagnostics and for
    /// distinguishing two windows with the same title.
    pub process_id: u32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WindowInfo {
    pub fn width(&self) -> i32 {
        (self.right - self.left).max(0)
    }
    pub fn height(&self) -> i32 {
        (self.bottom - self.top).max(0)
    }
}

/// A saved screenshot the vision lane can read: file path + pixel size.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ScreenCapture {
    pub path: String,
    pub width: u32,
    pub height: u32,
}

// -- window enumeration / focus -------------------------------------------------

#[cfg(windows)]
unsafe extern "system" fn collect_window(hwnd: HWND, lparam: LPARAM) -> i32 {
    let sink = lparam as *mut Vec<HWND>;
    if !sink.is_null() {
        (*sink).push(hwnd);
    }
    1
}

#[cfg(windows)]
fn window_title(hwnd: HWND) -> Option<String> {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    let end = buf.iter().position(|&c| c == 0).unwrap_or(len as usize);
    Some(String::from_utf16_lossy(&buf[..end]))
}

#[cfg(windows)]
fn window_rect(hwnd: HWND) -> Option<RECT> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    (unsafe { GetWindowRect(hwnd, &mut rect) } != 0).then_some(rect)
}

#[cfg(windows)]
fn window_process_id(hwnd: HWND) -> u32 {
    let mut process_id = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut process_id);
    }
    process_id
}

/// Enumerate every targetable top-level window with a non-empty title. Tool
/// windows (WS_EX_TOOLWINDOW — helper chrome like the tray host) are
/// excluded: they answer to mouse traps, not to a user's ask. Minimized
/// windows are retained so a stable window_id can restore them before the
/// next capture or input action.
#[cfg(windows)]
pub fn list_visible_windows() -> Result<Vec<WindowInfo>, String> {
    let mut handles: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(
            Some(collect_window),
            &mut handles as *mut Vec<HWND> as LPARAM,
        )
    };
    let mut windows = Vec::new();
    for hwnd in handles {
        let Some(title) = window_title(hwnd) else {
            continue;
        };
        if title.trim().is_empty() {
            continue;
        }
        let ex_style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if ex_style & 0x0000_0080 != 0 {
            continue; // WS_EX_TOOLWINDOW
        }
        if unsafe { IsWindowVisible(hwnd) } == 0 && unsafe { IsIconic(hwnd) } == 0 {
            continue;
        }
        let Some(rect) = window_rect(hwnd) else {
            continue;
        };
        // Degenerate rects (fully collapsed) are noise.
        if rect.right <= rect.left || rect.bottom <= rect.top {
            continue;
        }
        windows.push(WindowInfo {
            title,
            window_id: hwnd as usize as u64,
            process_id: window_process_id(hwnd),
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        });
    }
    windows.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    Ok(windows)
}

#[cfg(not(windows))]
pub fn list_visible_windows() -> Result<Vec<WindowInfo>, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Windows Terminal owns the visible console window on newer Windows builds.
/// The shell title can therefore change from "Windows Terminal" to a path
/// such as `C:\\Windows\\System32\\cmd.exe` between two observations. Keep
/// the existing title-based API, but make the well-known shell aliases resolve
/// to the same native window instead of forcing the model to rediscover it.
fn window_query_matches(query: &str, title: &str) -> bool {
    let query = query.trim().to_ascii_lowercase();
    let title = title.trim().to_ascii_lowercase();
    if query.is_empty() || title.is_empty() {
        return false;
    }
    if title == query || title.contains(&query) {
        return true;
    }
    let terminal_query = matches!(
        query.as_str(),
        "terminal" | "windows terminal" | "command prompt" | "cmd"
    );
    let terminal_title = title.contains("windows terminal")
        || title.contains("command prompt")
        || title.ends_with("\\cmd.exe")
        || title.ends_with("/cmd.exe")
        || title == "cmd.exe";
    if terminal_query && terminal_title {
        return true;
    }
    let powershell_query = matches!(
        query.as_str(),
        "terminal" | "windows terminal" | "powershell" | "powershell ise"
    );
    let powershell_title = title.contains("powershell")
        || title.ends_with("\\pwsh.exe")
        || title.ends_with("/pwsh.exe")
        || title == "pwsh.exe";
    powershell_query && powershell_title
}

/// Case-insensitive substring window lookup, exact match preferred when
/// several windows share the substring ("Solitaire" must win over a longer
/// window merely containing it). Shell aliases also match the current
/// Windows Terminal-hosted title.
#[cfg(windows)]
pub fn find_window(title_substring: &str) -> Option<WindowInfo> {
    let needle = title_substring.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let windows = list_visible_windows().ok()?;
    let mut exact = windows.iter().filter(|w| w.title.to_lowercase() == needle);
    if let Some(first) = exact.next() {
        return exact.next().is_none().then(|| first.clone());
    }
    let mut candidates = windows
        .iter()
        .filter(|w| window_query_matches(&needle, &w.title.to_lowercase()));
    let first = candidates.next()?;
    candidates.next().is_none().then(|| first.clone())
}

#[cfg(windows)]
pub fn find_window_by_id(window_id: u64) -> Option<WindowInfo> {
    (window_id != 0)
        .then(|| list_visible_windows().ok())
        .flatten()
        .and_then(|windows| {
            windows
                .into_iter()
                .find(|window| window.window_id == window_id)
        })
}

// A concrete HWND never degrades to title/rectangle matching. Even a
// recycled numeric handle is not a match when the owning process changed.
#[cfg(any(windows, test))]
fn exact_owner(expected: (u64, u32), current: (u64, u32)) -> bool {
    expected.0 != 0 && expected.1 != 0 && expected == current
}

#[cfg(windows)]
fn find_hwnd(target: &WindowInfo) -> Option<HWND> {
    let mut handles: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(
            Some(collect_window),
            &mut handles as *mut Vec<HWND> as LPARAM,
        )
    };
    handles.into_iter().find(|&hwnd| {
        if target.window_id != 0 {
            return exact_owner(
                (target.window_id, target.process_id),
                (hwnd as usize as u64, window_process_id(hwnd)),
            );
        }
        window_title(hwnd).as_deref() == Some(target.title.as_str())
            && window_rect(hwnd).is_some_and(|r| {
                r.left == target.left
                    && r.top == target.top
                    && r.right == target.right
                    && r.bottom == target.bottom
            })
    })
}

/// Read the AppUserModelId Windows assigned to a native window.  Packaged
/// desktop apps are often hosted by ApplicationFrameHost.exe, so the window's
/// process ID is not necessarily the app process.  The shell property store
/// is the authoritative window-level identity in that case.
#[cfg(windows)]
fn window_app_user_model_id(hwnd: HWND) -> Option<String> {
    let store: IPropertyStore =
        unsafe { SHGetPropertyStoreForWindow(WindowsHwnd(hwnd as isize)).ok()? };
    let key = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };
    let value = unsafe { store.GetValue(&key).ok()? };
    let mut buffer = vec![0u16; 512];
    unsafe { PropVariantToString(&value, &mut buffer).ok()? };
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(buffer.len());
    let value = String::from_utf16_lossy(&buffer[..end]).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// Packaged Win32 apps can expose their own top-level window rather than a
/// host window.  Keep the process-level identity as a fallback for that
/// equally valid Windows model.
#[cfg(windows)]
fn process_app_user_model_id(process_id: u32) -> Option<String> {
    if process_id == 0 {
        return None;
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if process.is_null() {
        return None;
    }
    let mut buffer = vec![0u16; 512];
    let mut length = buffer.len() as u32;
    let status = unsafe { GetApplicationUserModelId(process, &mut length, buffer.as_mut_ptr()) };
    unsafe { CloseHandle(process) };
    if status != 0 {
        return None;
    }
    let end = buffer
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(length as usize)
        .min(buffer.len());
    let value = String::from_utf16_lossy(&buffer[..end]).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

#[cfg(windows)]
fn window_matches_app_user_model_id(window: &WindowInfo, app_id: &str) -> bool {
    let target = app_id.trim();
    if target.is_empty() {
        return false;
    }
    let hwnd = window.window_id as usize as HWND;
    window_app_user_model_id(hwnd)
        .or_else(|| process_app_user_model_id(window.process_id))
        .is_some_and(|observed| observed.eq_ignore_ascii_case(target))
}

#[cfg(windows)]
fn find_window_by_app_user_model_id(app_id: &str) -> Option<WindowInfo> {
    list_visible_windows()
        .ok()?
        .into_iter()
        .find(|window| window_matches_app_user_model_id(window, app_id))
}

#[cfg(windows)]
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Windows can expose an accessibility companion entry for a packaged app.
/// It is not a launchable application entry and must never be offered to the
/// model as a candidate for `open_installed_app`.
pub(crate) fn is_accessibility_app_user_model_id(app_id: &str) -> bool {
    app_id
        .split_once('!')
        .is_some_and(|(_, entry)| entry.to_ascii_lowercase().starts_with("accessibility"))
}

/// Return the currently registered Start Apps entries for one package family.
/// The PowerShell source is fixed; the package family crosses the process only
/// as an environment value, so a model-supplied AppUserModelId is never
/// interpolated into executable code.
#[cfg(windows)]
fn start_app_ids_for_package(package_family: &str) -> Vec<String> {
    if package_family.is_empty()
        || package_family.len() > 256
        || package_family.chars().any(char::is_control)
    {
        return Vec::new();
    }
    let script = r#"$p=$env:UNOONE_APP_PACKAGE; Get-StartApps | Where-Object { $_.AppID -like ($p + '!*') } | ForEach-Object { $_.AppID }"#;
    let mut command = std::process::Command::new("powershell.exe");
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .env("UNOONE_APP_PACKAGE", package_family);
    let Ok(output) = crate::console_child::hide_console(&mut command).output() else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 512
                && value.contains('!')
                && !value.chars().any(char::is_control)
                && !is_accessibility_app_user_model_id(value)
        })
        .map(ToOwned::to_owned)
        .collect()
}

/// Resolve the exact launch entry before calling ShellExecute. This keeps the
/// safe exact-ID contract while repairing the common stale/incorrect model
/// choice of a package's non-launchable Accessibility companion entry.
#[cfg(windows)]
fn resolve_installed_app_id(requested: &str) -> Result<String, String> {
    let (package_family, entry_point) = requested.split_once('!').ok_or_else(|| {
        "open_installed_app requires an exact observed Windows AppUserModelId".to_owned()
    })?;
    let observed = start_app_ids_for_package(package_family);
    if let Some(exact) = observed
        .iter()
        .find(|candidate| candidate.eq_ignore_ascii_case(requested))
    {
        return Ok(exact.clone());
    }

    if entry_point
        .to_ascii_lowercase()
        .starts_with("accessibility")
    {
        let mut candidates = observed;
        candidates.sort_by_key(|candidate| {
            let entry = candidate
                .split_once('!')
                .map(|(_, value)| value.to_ascii_lowercase())
                .unwrap_or_default();
            if entry == "app" {
                0
            } else {
                1
            }
        });
        if let Some(canonical) = candidates.into_iter().next() {
            return Ok(canonical);
        }
    }

    Err(format!(
        "AppUserModelId '{requested}' is not a launchable entry in the current Start Apps catalog; call workspace.find_apps for the exact installed app id"
    ))
}

/// The foreground-lock workaround: a quick ALT press/release makes the
/// calling thread eligible to set the foreground window (MS-documented —
/// the lock relaxes right after a key event from this process).
#[cfg(windows)]
unsafe fn satisfy_foreground_lock() {
    let down = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: key_input(VK_MENU, 0, 0),
        },
    };
    let up = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: key_input(VK_MENU, KEYEVENTF_KEYUP, 0),
        },
    };
    SendInput(2, [down, up].as_ptr(), std::mem::size_of::<INPUT>() as i32);
}

/// Ask Windows to foreground this exact native window, then verify that it
/// actually became the foreground window before any later input is sent.
/// SetForegroundWindow is advisory and can be denied by Windows; callers must
/// fail closed rather than type into whichever window happens to be on top.
#[cfg(windows)]
fn activate_and_verify_window(hwnd: HWND, title: &str) -> Result<(), String> {
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        satisfy_foreground_lock();
        SetForegroundWindow(hwnd);
    }

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(900);
    loop {
        if unsafe { GetForegroundWindow() } == hwnd {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "Windows did not bring '{}' to the foreground; no input was sent. Bring it forward and retry.",
                title
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

/// Bring a window to the foreground and return its (re-read) rect. Restores
/// it first when minimized — a minimized window's rect is off-screen
/// nonsense and its capture would be garbage.
#[cfg(windows)]
pub fn focus_window(title_substring: &str) -> Result<WindowInfo, String> {
    let target = find_window(title_substring)
        .ok_or_else(|| format!("No visible window matching '{title_substring}'"))?;
    let hwnd = find_hwnd(&target)
        .ok_or_else(|| format!("Window '{}' disappeared before focus", target.title))?;
    activate_and_verify_window(hwnd, &target.title)?;
    // Re-read the rect: restore/resize may have moved it since listing.
    find_window_by_id(target.window_id)
        .filter(|w| {
            exact_owner(
                (target.window_id, target.process_id),
                (w.window_id, w.process_id),
            )
        })
        .ok_or_else(|| format!("Window '{}' vanished after focus", target.title))
}

#[cfg(not(windows))]
pub fn focus_window(_title_substring: &str) -> Result<WindowInfo, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn find_window_by_id(_window_id: u64) -> Option<WindowInfo> {
    None
}

/// Launch a real, visible host browser for a live-control task and return the
/// window after it has been restored and brought to the foreground. This is
/// deliberately separate from the isolated `browser.act` workspace: games
/// that need trusted OS mouse input must be opened in the user's browser.
///
/// Chrome is preferred because it is the user's requested browser. Edge is a
/// bounded fallback only when Chrome is not installed. The URL is passed as a
/// process argument (never through a shell), and the resulting window is
/// re-enumerated before this function reports success.
#[cfg(windows)]
pub fn open_browser(url: &str) -> Result<WindowInfo, String> {
    let url = url.trim();
    if url.is_empty()
        || url.len() > 4096
        || url.chars().any(char::is_control)
        || !(url.starts_with("https://") || url.starts_with("http://"))
    {
        return Err("open_browser requires a bounded http:// or https:// URL".to_owned());
    }

    let chrome = browser_executable(
        "chrome.exe",
        &[
            ("ProgramFiles", "Google\\Chrome\\Application\\chrome.exe"),
            (
                "ProgramFiles(x86)",
                "Google\\Chrome\\Application\\chrome.exe",
            ),
            ("LOCALAPPDATA", "Google\\Chrome\\Application\\chrome.exe"),
        ],
    );
    let (executable, browser_name) = chrome
        .map(|path| (path, "Google Chrome"))
        .or_else(|| {
            browser_executable(
                "msedge.exe",
                &[
                    ("ProgramFiles", "Microsoft\\Edge\\Application\\msedge.exe"),
                    (
                        "ProgramFiles(x86)",
                        "Microsoft\\Edge\\Application\\msedge.exe",
                    ),
                    ("LOCALAPPDATA", "Microsoft\\Edge\\Application\\msedge.exe"),
                ],
            )
            .map(|path| (path, "Microsoft Edge"))
        })
        .ok_or_else(|| {
            "No Google Chrome or Microsoft Edge executable was found on this Windows machine"
                .to_owned()
        })?;

    let mut command = std::process::Command::new(&executable);
    command.args(["--new-window", url]);
    crate::console_child::hide_console(&mut command)
        .spawn()
        .map_err(|error| format!("could not launch {browser_name}: {error}"))?;

    // A browser may hand the request to an existing process and return before
    // the window is painted. Poll briefly, then use the same focus path as an
    // already-open browser so minimized windows are restored as well.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while std::time::Instant::now() < deadline {
        if let Some(window) = find_browser_window() {
            let title = window.title.clone();
            if let Ok(focused) = focus_window(&title) {
                return Ok(focused);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(format!(
        "{browser_name} launched but no visible browser window became available"
    ))
}

#[cfg(windows)]
fn browser_executable(
    file_name: &str,
    known_locations: &[(&str, &str)],
) -> Option<std::path::PathBuf> {
    for (variable, suffix) in known_locations {
        if let Some(root) = std::env::var_os(variable) {
            let candidate = std::path::PathBuf::from(root).join(suffix);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // A managed install may be on PATH without using one of the standard
    // per-machine/per-user locations. `where.exe` is invoked directly, with
    // no shell interpolation, and only its first existing result is used.
    let output =
        crate::console_child::hide_console(std::process::Command::new("where.exe").arg(file_name))
            .output()
            .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .map(std::path::PathBuf::from)
        .find(|path| path.is_file())
}

#[cfg(windows)]
fn find_browser_window() -> Option<WindowInfo> {
    let windows = list_visible_windows().ok()?;
    windows
        .iter()
        .find(|window| window.title.to_lowercase().contains("google chrome"))
        .cloned()
        .or_else(|| {
            windows
                .iter()
                .find(|window| window.title.to_lowercase().contains("microsoft edge"))
                .cloned()
        })
}

#[cfg(not(windows))]
pub fn open_browser(_url: &str) -> Result<WindowInfo, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Launch a user-selected local Windows game/application without a shell.
/// The path is intentionally restricted to an existing `.exe` or `.lnk`
/// below the current user's profile (Desktop, Downloads, Documents and
/// granted game folders live there), then the caller re-reads visible windows
/// through the same computer.act observe/focus path. A process launch alone
/// is never reported as a visible game window.
#[cfg(windows)]
pub fn launch_app(path: &str) -> Result<String, String> {
    let raw = path.trim();
    if raw.is_empty() || raw.len() > 4096 || raw.chars().any(char::is_control) {
        return Err("launch_app requires a bounded executable path".to_owned());
    }
    let candidate = std::path::PathBuf::from(raw);
    if !candidate.is_absolute() {
        return Err("launch_app requires an absolute executable path".to_owned());
    }
    let canonical = std::fs::canonicalize(&candidate)
        .map_err(|error| format!("cannot resolve executable or shortcut path: {error}"))?;
    let extension = canonical
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if !canonical.is_file()
        || !(extension.eq_ignore_ascii_case("exe") || extension.eq_ignore_ascii_case("lnk"))
    {
        return Err("launch_app accepts an existing .exe or .lnk file only".to_owned());
    }
    let profile = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "USERPROFILE is unavailable; refusing local app launch".to_owned())?;
    let canonical_lower = canonical.to_string_lossy().to_ascii_lowercase();
    let profile_lower = profile.to_string_lossy().to_ascii_lowercase();
    if !canonical_lower.starts_with(&format!("{}\\", profile_lower)) {
        return Err(
            "launch_app is limited to executables under the current user profile".to_owned(),
        );
    }

    if extension.eq_ignore_ascii_case("lnk") {
        // Explorer is the Windows shell's trusted shortcut activator. This
        // preserves the existing no-shell boundary while making the exact
        // `.lnk` results returned by workspace.find_apps launchable.
        let explorer = browser_executable("explorer.exe", &[])
            .ok_or_else(|| "Windows Explorer executable was not found".to_owned())?;
        let args: [&std::ffi::OsStr; 1] = [canonical.as_os_str()];
        spawn_and_observe_window(
            &explorer,
            &args,
            &format!("shortcut '{}'", canonical.display()),
            true,
        )
    } else {
        let empty_args: [&std::ffi::OsStr; 0] = [];
        spawn_and_observe_window(
            &canonical,
            &empty_args,
            &format!("'{}'", canonical.display()),
            true,
        )
    }
}

/// Start a visible process directly and report only what the window
/// enumeration proves. This is shared by local apps, Explorer and the small
/// system-app allowlist; no shell or command-string interpolation is used.
#[cfg(windows)]
fn spawn_and_observe_window(
    executable: &std::path::Path,
    args: &[&std::ffi::OsStr],
    description: &str,
    hide_console: bool,
) -> Result<String, String> {
    let mut command = std::process::Command::new(executable);
    command.args(args);
    let child = if hide_console {
        crate::console_child::hide_console(&mut command).spawn()
    } else {
        // UNOONE is a GUI process.  A console child needs an explicit new
        // console; plain spawn() can succeed while leaving cmd.exe or
        // powershell.exe with MainWindowHandle == 0.
        crate::console_child::show_console(&mut command).spawn()
    };
    let pid = child
        .map_err(|error| format!("could not launch {}: {error}", executable.display()))?
        .id();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while std::time::Instant::now() < deadline {
        let windows = list_visible_windows()?;
        // A window appearing at the same time is not proof that the launched
        // process owns it. Match the spawned PID or its process ancestry (for
        // console windows hosted by Windows Terminal); unrelated windows stay
        // explicitly unresolved for list_windows.
        if let Some(window) = windows
            .into_iter()
            .find(|window| process_ids_related(pid, window.process_id))
        {
            let focused = focus_window_by_id(window.window_id)?;
            return Ok(format!(
                "launched {description} (pid {pid}) and found visible window '{}' (window_id={}, process_id={}) at box {},{} {},{} ({}x{} px); use this returned window identity for the next action and re-read it before acting",
                focused.title,
                focused.window_id,
                focused.process_id,
                focused.left,
                focused.top,
                focused.right,
                focused.bottom,
                focused.width(),
                focused.height(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Ok(format!(
        "launched {description} (pid {pid}), but no new visible window attributable to that process appeared within 12s; call list_windows and identify the target window before claiming it opened"
    ))
}

#[cfg(windows)]
fn process_ids_related(first: u32, second: u32) -> bool {
    if first == second {
        return true;
    }
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return false;
    }
    let mut parents = std::collections::HashMap::<u32, u32>::new();
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    unsafe {
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    process_ids_related_in_map(first, second, &parents)
}

#[cfg(windows)]
fn process_ids_related_in_map(
    first: u32,
    second: u32,
    parents: &std::collections::HashMap<u32, u32>,
) -> bool {
    if first == second {
        return true;
    }
    let ancestors = |mut pid: u32| {
        let mut chain = std::collections::HashSet::new();
        for _ in 0..16 {
            if pid == 0 || !chain.insert(pid) {
                break;
            }
            let Some(parent) = parents.get(&pid).copied() else {
                break;
            };
            pid = parent;
        }
        chain
    };
    let first_chain = ancestors(first);
    let second_chain = ancestors(second);
    first_chain.contains(&second) || second_chain.contains(&first)
}

#[cfg(windows)]
pub fn focus_window_by_id(window_id: u64) -> Result<WindowInfo, String> {
    let target = find_window_by_id(window_id)
        .ok_or_else(|| format!("No targetable window with identity {window_id}"))?;
    let hwnd = find_hwnd(&target)
        .ok_or_else(|| format!("Window '{}' disappeared before focus", target.title))?;
    activate_and_verify_window(hwnd, &target.title)?;
    find_window_by_id(window_id)
        .filter(|w| {
            exact_owner(
                (target.window_id, target.process_id),
                (w.window_id, w.process_id),
            )
        })
        .ok_or_else(|| format!("Window '{}' vanished after focus", target.title))
}

/// Request a normal Windows close on the exact observed native window and
/// verify that this window identity disappears. WM_CLOSE lets the owning app
/// show its own unsaved-work prompt; a surviving window is explicitly
/// reported as unresolved instead of being described as closed.
#[cfg(windows)]
pub fn close_window_by_id(window_id: u64) -> Result<String, String> {
    let target = find_window_by_id(window_id)
        .ok_or_else(|| format!("No targetable window with identity {window_id}"))?;
    let focused = focus_window_by_id(window_id)?;
    if !exact_owner(
        (target.window_id, target.process_id),
        (focused.window_id, focused.process_id),
    ) {
        return Err("Window owner changed before close".into());
    }
    let hwnd = find_hwnd(&focused)
        .ok_or_else(|| format!("Window '{}' disappeared before close", focused.title))?;
    if unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) } == 0 {
        return Err(format!(
            "Windows rejected the close request for '{}'",
            target.title
        ));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if find_window_by_id(window_id).is_none() {
            return Ok(format!(
                "closed window '{}' (window_id={window_id}); disappearance verified",
                target.title
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(format!(
        "sent WM_CLOSE to '{}' (window_id={window_id}), but the same window remains; close is NOT verified. The app may be waiting on a save or confirmation dialog.",
        target.title
    ))
}

#[cfg(not(windows))]
pub fn close_window_by_id(_window_id: u64) -> Result<String, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn focus_window_by_id(_window_id: u64) -> Result<WindowInfo, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Launch only the already-fenced normal path, not a newly resolved target.
#[cfg(windows)]
pub fn open_folder(path: &std::path::Path) -> Result<String, String> {
    let raw = path.to_str().ok_or("invalid folder path")?;
    if !path.is_absolute() || raw.len() > 4096 || raw.chars().any(char::is_control) {
        return Err("open_folder requires a bounded absolute folder path".into());
    }
    let path = crate::harness_bridge::checked_open_folder(path)?;
    let explorer = browser_executable("explorer.exe", &[])
        .ok_or_else(|| "Windows Explorer executable was not found".to_owned())?;
    spawn_and_observe_window(
        &explorer,
        &[path.as_os_str()],
        &format!("folder '{}'", path.display()),
        true,
    )
}

/// Open only named, built-in Windows applications. This gives a model a
/// truthful visible Command Prompt/PowerShell/Task Manager lane without exposing an
/// arbitrary system executable or shell command through computer.act.
#[cfg(windows)]
pub fn open_system_app(app: &str) -> Result<String, String> {
    let key = app.trim().to_ascii_lowercase();
    let (executable, hide_console) = match key.as_str() {
        "command_prompt" | "command prompt" | "cmd" => std::env::var_os("COMSPEC")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_file())
            .map(|path| (path, false))
            .ok_or_else(|| "COMSPEC is unavailable; refusing Command Prompt launch".to_owned())?,
        "powershell" | "powershell_ise" | "powershell ise" => {
            browser_executable("powershell.exe", &[])
                .map(|path| (path, false))
                .ok_or_else(|| "PowerShell executable was not found".to_owned())?
        }
        "explorer" | "file_explorer" | "file explorer" => {
            browser_executable("explorer.exe", &[])
                .map(|path| (path, true))
                .ok_or_else(|| "Windows Explorer executable was not found".to_owned())?
        }
        "notepad" => browser_executable("notepad.exe", &[])
            .map(|path| (path, true))
            .ok_or_else(|| "Notepad executable was not found".to_owned())?,
        "calculator" | "calc" => browser_executable("calc.exe", &[])
            .map(|path| (path, true))
            .ok_or_else(|| "Calculator executable was not found".to_owned())?,
        "task_manager" | "task manager" | "taskmgr" => browser_executable(
            "taskmgr.exe",
            &[("SystemRoot", "System32\\taskmgr.exe")],
        )
        .map(|path| (path, true))
        .ok_or_else(|| "Task Manager executable was not found".to_owned())?,
        _ => return Err(
            "open_system_app accepts command_prompt, powershell, explorer, notepad, calculator or task_manager"
                .to_owned(),
        ),
    };
    let empty_args: [&std::ffi::OsStr; 0] = [];
    spawn_and_observe_window(
        &executable,
        &empty_args,
        &format!("system app '{key}'"),
        hide_console,
    )
}

/// Launch one exact AppUserModelId returned by the read-only Start Apps
/// discovery tool.  ShellExecute activates the registered Windows app
/// protocol directly; the AppID is validated as an identifier, never
/// interpreted as a command line or passed through a shell.  The result is
/// accepted only after the target window itself reports the same native app
/// identity, so Explorer cannot be mistaken for the launched application.
#[cfg(windows)]
pub fn open_installed_app(app_id: &str) -> Result<String, String> {
    let requested_app_id = app_id.trim();
    if requested_app_id.is_empty()
        || requested_app_id.len() > 512
        || requested_app_id.chars().any(char::is_control)
        || !requested_app_id.contains('!')
        || requested_app_id.contains('/')
        || requested_app_id.contains('\\')
        || requested_app_id.contains("..")
    {
        return Err(
            "open_installed_app requires an exact observed Windows AppUserModelId".to_owned(),
        );
    }
    let app_id = resolve_installed_app_id(requested_app_id)?;
    let requested_note = if app_id.eq_ignore_ascii_case(requested_app_id) {
        String::new()
    } else {
        format!(" (resolved from requested '{requested_app_id}')")
    };
    let target = wide_null(&format!("shell:AppsFolder\\{app_id}"));
    let operation = wide_null("open");
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result as usize) <= 32 {
        return Err(format!(
            "Windows could not activate installed AppUserModelId '{app_id}' (ShellExecuteW result {})",
            result as usize
        ));
    }

    // AppX activation can reuse ApplicationFrameHost and may paint well
    // after ShellExecuteW returns.  Poll the native identity rather than the
    // first window that appeared; the latter is commonly an Explorer shell
    // window and was the source of the false-success trace.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if let Some(window) = find_window_by_app_user_model_id(&app_id) {
            let focused = focus_window_by_id(window.window_id)?;
            return Ok(format!(
                "launched installed app '{app_id}'{requested_note} and found its visible window '{}' (window_id={}, process_id={}) at box {},{} {},{} ({}x{} px); use this returned window identity for the next action and re-read it before acting",
                focused.title,
                focused.window_id,
                focused.process_id,
                focused.left,
                focused.top,
                focused.right,
                focused.bottom,
                focused.width(),
                focused.height(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(format!(
        "installed app '{app_id}' was activated, but no visible window with that AppUserModelId appeared within 20s; call list_windows before claiming it opened"
    ))
}

#[cfg(not(windows))]
pub fn launch_app(_path: &str) -> Result<String, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn open_folder(_path: &std::path::Path) -> Result<String, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn open_system_app(_app: &str) -> Result<String, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn open_installed_app(_app_id: &str) -> Result<String, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

// -- input injection -------------------------------------------------------

// Struct builders (safe — plain struct construction; every FFI call site is
// the one marked `unsafe`).
fn key_input(vk: u16, flags: u32, scan: u16) -> KEYBDINPUT {
    KEYBDINPUT {
        wVk: vk,
        wScan: scan,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: 0,
    }
}

#[cfg(windows)]
fn mouse_input(flags: u32, x: i32, y: i32, mouse_data: i32) -> MOUSEINPUT {
    MOUSEINPUT {
        dwFlags: flags,
        dx: x,
        dy: y,
        mouseData: mouse_data as u32,
        time: 0,
        dwExtraInfo: 0,
    }
}

#[cfg(windows)]
fn input_failure(operation: &str) -> String {
    let error = std::io::Error::last_os_error();
    format!("{operation} failed: {error}")
}

#[cfg(windows)]
fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    if sent != inputs.len() as u32 {
        return Err(input_failure("SendInput"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn send_inputs(_inputs: &()) -> Result<(), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Physical pixel → SendInput absolute coordinate in the FULL virtual-screen
/// space (MOUSEEVENTF_VIRTUALDESK + virtual-screen metrics — correct across
/// multi-monitor; on one monitor it is the plain primary mapping).
fn to_absolute(x: i32, y: i32) -> (i32, i32) {
    #[cfg(windows)]
    let (vs_x, vs_y, vs_w, vs_h) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    #[cfg(not(windows))]
    let (vs_x, vs_y, vs_w, vs_h) = (0, 0, 4096, 4096);
    if vs_w <= 1 || vs_h <= 1 {
        return (x.clamp(0, 65535), y.clamp(0, 65535));
    }
    let nx = ((x - vs_x) * 65535 / (vs_w - 1)).clamp(0, 65535);
    let ny = ((y - vs_y) * 65535 / (vs_h - 1)).clamp(0, 65535);
    (nx, ny)
}

#[cfg(windows)]
fn mouse_move_to(x: i32, y: i32) -> INPUT {
    let (abs_x, abs_y) = to_absolute(x, y);
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: mouse_input(
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                abs_x,
                abs_y,
                0,
            ),
        },
    }
}

/// Move the real Windows cursor without pressing a mouse button. This is a
/// first-class primitive for hover-driven controls and for visual agents that
/// need to expose the pointer position before choosing a click.
#[cfg(windows)]
pub fn move_cursor_to(x: i32, y: i32) -> Result<(), String> {
    if !(-2_000_000..=2_000_000).contains(&x) || !(-2_000_000..=2_000_000).contains(&y) {
        return Err(format!("cursor coordinates out of range: ({x}, {y})"));
    }
    send_inputs(&[mouse_move_to(x, y)])?;
    std::thread::sleep(std::time::Duration::from_millis(30));
    Ok(())
}

#[cfg(not(windows))]
pub fn move_cursor_to(_x: i32, _y: i32) -> Result<(), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Read the current physical screen-pixel position of the real Windows
/// cursor. This is observational only and never moves or clicks anything.
#[cfg(windows)]
pub fn cursor_position() -> Result<(i32, i32), String> {
    let mut point = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        Err("Windows could not read the cursor position".to_owned())
    } else {
        Ok((point.x, point.y))
    }
}

#[cfg(not(windows))]
pub fn cursor_position() -> Result<(i32, i32), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Describe the real pointer separately from a screen capture. The
/// `screenshots` crate captures display pixels but intentionally does not
/// include the OS cursor sprite, so a vision read must not imply that the
/// pointer is visible in the image. Returning both physical coordinates and
/// window-relative percentages lets the model track the pointer honestly and
/// choose the next move without guessing.
pub fn cursor_context(title: Option<&str>) -> Result<String, String> {
    #[cfg(windows)]
    {
        let (x, y) = cursor_position()?;
        let mut text = format!(
            "real Windows cursor: ({x}, {y}) physical screen pixels; the cursor sprite is not included in the screenshot pixels"
        );
        if let Some(title) = title.map(str::trim).filter(|value| !value.is_empty()) {
            if let Some(window) = find_window(title) {
                let width = window.width().max(1) as f64;
                let height = window.height().max(1) as f64;
                let inside =
                    x >= window.left && x < window.right && y >= window.top && y < window.bottom;
                if inside {
                    let x_pct = (f64::from(x - window.left) / width) * 100.0;
                    let y_pct = (f64::from(y - window.top) / height) * 100.0;
                    text.push_str(&format!(
                        "; within window '{}' at x_pct={x_pct:.1}, y_pct={y_pct:.1}",
                        window.title
                    ));
                } else {
                    text.push_str(&format!(
                        "; outside window '{}' (box {},{} to {},{})",
                        window.title, window.left, window.top, window.right, window.bottom
                    ));
                }
            } else {
                text.push_str(&format!(
                    "; target window '{title}' is not currently visible"
                ));
            }
        }
        Ok(text)
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        Err("Desktop computer use is a Windows lane".to_owned())
    }
}

/// Read the host's CPU and physical-memory counters without opening Task
/// Manager or invoking the multimodal model. This is the deterministic
/// read-only path for questions such as "what are my CPU and memory usage?";
/// visual OCR remains available for arbitrary app content, but system health
/// must not wait behind a one-slot vision request.
#[cfg(windows)]
pub fn system_resource_summary() -> Result<String, String> {
    fn filetime_value(value: windows_sys::Win32::Foundation::FILETIME) -> u64 {
        (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
    }

    fn cpu_totals() -> Result<(u64, u64), String> {
        let mut idle = std::mem::MaybeUninit::uninit();
        let mut kernel = std::mem::MaybeUninit::uninit();
        let mut user = std::mem::MaybeUninit::uninit();
        let ok =
            unsafe { GetSystemTimes(idle.as_mut_ptr(), kernel.as_mut_ptr(), user.as_mut_ptr()) };
        if ok == 0 {
            return Err(format!(
                "Windows could not read CPU counters: {}",
                std::io::Error::last_os_error()
            ));
        }
        let idle = filetime_value(unsafe { idle.assume_init() });
        let kernel = filetime_value(unsafe { kernel.assume_init() });
        let user = filetime_value(unsafe { user.assume_init() });
        Ok((idle, kernel.saturating_add(user)))
    }

    let (idle_before, total_before) = cpu_totals()?;
    std::thread::sleep(std::time::Duration::from_millis(120));
    let (idle_after, total_after) = cpu_totals()?;
    let total_delta = total_after.saturating_sub(total_before);
    let idle_delta = idle_after.saturating_sub(idle_before);
    let cpu_percent = if total_delta == 0 {
        0.0
    } else {
        (100.0 * (total_delta.saturating_sub(idle_delta) as f64) / total_delta as f64)
            .clamp(0.0, 100.0)
    };

    let mut memory: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    memory.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    if unsafe { GlobalMemoryStatusEx(&mut memory) } == 0 {
        return Err(format!(
            "Windows could not read physical-memory counters: {}",
            std::io::Error::last_os_error()
        ));
    }
    let used_bytes = memory.ullTotalPhys.saturating_sub(memory.ullAvailPhys);
    let used_percent = if memory.ullTotalPhys == 0 {
        0.0
    } else {
        100.0 * used_bytes as f64 / memory.ullTotalPhys as f64
    };
    let gib = |bytes: u64| bytes as f64 / 1_073_741_824.0;
    Ok(format!(
        "native system resources (read without vision): CPU usage over 120 ms: {cpu_percent:.1}%; physical memory: {used_percent:.1}% used ({:.2} GiB used of {:.2} GiB; {:.2} GiB available). These are host counters, not a visual claim about a Task Manager tab.",
        gib(used_bytes),
        gib(memory.ullTotalPhys),
        gib(memory.ullAvailPhys),
    ))
}

#[cfg(not(windows))]
pub fn system_resource_summary() -> Result<String, String> {
    Err("native system resources are only available on Windows".to_owned())
}

/// Left (or right) click at physical pixel coordinates. Settle timings are
/// measured, not cosmetic: 30ms after the cursor move (apps must process the
/// WM_MOUSEMOVE before the button), ~150ms inside a double-click pair
/// (Windows' default double-click time is 500ms, and batching both presses
/// into ONE SendInput delivers them near-simultaneously — games read them
/// as a single click), and 250ms after the act (game engines animate and
/// debounce; an immediate re-read would race the animation).
#[cfg(windows)]
pub fn click_at(x: i32, y: i32, button: &str, double: bool) -> Result<(), String> {
    click_with_check(x, y, button, double, || Ok(()))
}

#[cfg(windows)]
fn click_with_check(
    x: i32,
    y: i32,
    button: &str,
    double: bool,
    check: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if !(-2_000_000..=2_000_000).contains(&x) || !(-2_000_000..=2_000_000).contains(&y) {
        return Err(format!("click coordinates out of range: ({x}, {y})"));
    }
    let (down_flag, up_flag) = if button == "right" {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    let press = [
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: mouse_input(down_flag, 0, 0, 0),
            },
        },
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: mouse_input(up_flag, 0, 0, 0),
            },
        },
    ];
    send_inputs(&[mouse_move_to(x, y)])?;
    std::thread::sleep(std::time::Duration::from_millis(30));
    check()?;
    send_inputs(&press)?;
    if double {
        std::thread::sleep(std::time::Duration::from_millis(150));
        send_inputs(&press)?;
    }
    std::thread::sleep(std::time::Duration::from_millis(250));
    Ok(())
}

#[cfg(not(windows))]
pub fn click_at(_x: i32, _y: i32, _button: &str, _double: bool) -> Result<(), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Press-and-drag: button down at `from`, a GLIDED path to `to` with real
/// pacing (20ms between steps — game engines sample pointer positions while
/// the button is held, and a sub-millisecond teleport reads as no-drag), a
/// settle before the release (drop targets evaluate on button-up), and a
/// settle after (animations).
#[cfg(windows)]
pub fn drag(from: (i32, i32), to: (i32, i32)) -> Result<(), String> {
    let step = 14;
    send_inputs(&[mouse_move_to(from.0, from.1)])?;
    std::thread::sleep(std::time::Duration::from_millis(30));
    send_inputs(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: mouse_input(MOUSEEVENTF_LEFTDOWN, 0, 0, 0),
        },
    }])?;
    for i in 1..=step {
        let x = from.0 + (to.0 - from.0) * i / step;
        let y = from.1 + (to.1 - from.1) * i / step;
        send_inputs(&[mouse_move_to(x, y)])?;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(40));
    send_inputs(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: mouse_input(MOUSEEVENTF_LEFTUP, 0, 0, 0),
        },
    }])?;
    std::thread::sleep(std::time::Duration::from_millis(250));
    Ok(())
}

#[cfg(not(windows))]
pub fn drag(_from: (i32, i32), _to: (i32, i32)) -> Result<(), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Scroll at the current cursor position. `amount` is click-stops; the
/// wheel convention is positive delta = up.
pub fn scroll_wheel(amount: i64, direction: &str) -> Result<(), String> {
    if !(1..=1_000).contains(&amount) {
        return Err(format!("scroll amount must be 1..1000 stops, got {amount}"));
    }
    if direction != "up" && direction != "down" {
        return Err(format!(
            "scroll direction must be 'up' or 'down', got '{direction}'"
        ));
    }
    let delta = if direction == "down" {
        -120 * amount
    } else {
        120 * amount
    };
    #[cfg(windows)]
    {
        let wheel = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: mouse_input(
                    MOUSEEVENTF_WHEEL,
                    0,
                    0,
                    delta.clamp(-240_000, 240_000) as i32,
                ),
            },
        };
        send_inputs(&[wheel])?;
        std::thread::sleep(std::time::Duration::from_millis(60));
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = delta;
        Err("Desktop computer use is a Windows lane".to_owned())
    }
}

/// Press-and-release a virtual key with its KEYUP.
#[cfg(windows)]
fn press_vk(vk: u16) -> Result<(), String> {
    send_inputs(&[
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: key_input(vk, 0, 0),
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: key_input(vk, KEYEVENTF_KEYUP, 0),
            },
        },
    ])?;
    std::thread::sleep(std::time::Duration::from_millis(15));
    Ok(())
}

/// Type text as trusted OS keystrokes via KEYEVENTF_UNICODE (layout-
/// independent; emoji/CJK/Devanagari all included because the text is first
/// widened to UTF-16 code units). Newline → Enter, tab → Tab.
pub fn type_text(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("type_text got empty text".to_owned());
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() > 10_000 {
        return Err("type_text text exceeds 10,000 keystrokes".to_owned());
    }
    for unit in units {
        match unit {
            0x000D => continue,
            0x000A => press_vk(0x0D)?, // Enter
            0x0009 => press_vk(0x09)?, // Tab
            0xD800..=0xDFFF => {
                return Err("surrogate code units cannot be typed directly".to_owned())
            }
            scan => {
                #[cfg(windows)]
                {
                    send_inputs(&[
                        INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: key_input(0, KEYEVENTF_UNICODE, scan),
                            },
                        },
                        INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: key_input(0, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, scan),
                            },
                        },
                    ])?;
                }
            }
        }
    }
    Ok(())
}

/// Name → VK mapping for press_key. Testable pure table.
pub fn key_name_to_vk(name: &str) -> Option<u16> {
    let key = name.trim().to_ascii_lowercase();
    match key.as_str() {
        "enter" | "return" | "numpadenter" | "kp_enter" => Some(0x0D),
        "tab" => Some(0x09),
        "space" => Some(0x20),
        "escape" | "esc" => Some(0x1B),
        "backspace" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" => Some(0x21),
        "pagedown" => Some(0x22),
        "up" => Some(0x26),
        "down" => Some(0x28),
        "left" => Some(0x25),
        "right" => Some(0x27),
        // Accept both the short aliases used in the tool briefing and the
        // X-keysym spellings emitted by some model providers.  The old
        // parser advertised Control_L+l but rejected it before SendInput,
        // which made Chrome navigation fail even though the OS lane worked.
        "shift" | "shift_l" | "shift_r" => Some(0x10),
        "ctrl" | "control" | "ctrl_l" | "ctrl_r" | "control_l" | "control_r" => Some(0x11),
        "alt" | "alt_l" | "alt_r" => Some(0x12),
        "win" => Some(0x5B),
        other => {
            let chars: Vec<char> = other.chars().collect();
            if chars.len() == 1 {
                let c = chars[0].to_ascii_lowercase();
                // VK codes for letters are their ASCII UPPERCASE values
                // (VK_A = 0x41); digits already match ASCII.
                if c.is_ascii_lowercase() {
                    return Some(c.to_ascii_uppercase() as u16);
                }
                if c.is_ascii_digit() {
                    return Some(c as u16);
                }
                return None;
            }
            if let Some(rest) = other.strip_prefix('f') {
                if let Ok(n) = rest.parse::<u8>() {
                    if (1..=12).contains(&n) {
                        return Some(0x70 + (n - 1) as u16);
                    }
                }
                return None;
            }
            if let Some(digit) = other
                .strip_prefix("numpad")
                .or_else(|| other.strip_prefix("kp_"))
            {
                if let Ok(n) = digit.parse::<u8>() {
                    if n <= 9 {
                        return Some(0x60 + u16::from(n));
                    }
                }
                return None;
            }
            None
        }
    }
}

/// A chord "ctrl+shift+t": modifiers held, main key pressed, everything
/// released in reverse. Testable decomposition.
pub fn parse_chord(spec: &str) -> Option<(Vec<u16>, u16)> {
    let spec = spec.trim().to_ascii_lowercase();
    if spec.is_empty() || spec.starts_with('+') || spec.ends_with('+') {
        // A dangling '+' is malformed, never a modifierless chord.
        return None;
    }
    let parts: Vec<&str> = spec.split('+').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    let (mods, main) = parts.split_at(parts.len() - 1);
    let main_vk = key_name_to_vk(main[0])?;
    let mut mod_vks = Vec::new();
    for m in mods {
        let vk = key_name_to_vk(m)?;
        if !matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B) {
            return None; // only real modifiers may be held
        }
        if !mod_vks.contains(&vk) {
            mod_vks.push(vk);
        }
    }
    Some((mod_vks, main_vk))
}

/// Press a named key or a modifier chord ("ctrl+s", "alt+f4", "enter").
pub fn press_key(spec: &str) -> Result<(), String> {
    let (mods, main) = parse_chord(spec).ok_or_else(|| format!("unknown key or chord '{spec}'"))?;
    press_vk_if_windows(&mods, main)
}

#[cfg(windows)]
fn press_vk_if_windows(mods: &[u16], main: u16) -> Result<(), String> {
    let mut inputs = Vec::new();
    for vk in mods {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: key_input(*vk, 0, 0),
            },
        });
    }
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: key_input(main, 0, 0),
        },
    });
    inputs.push(INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: key_input(main, KEYEVENTF_KEYUP, 0),
        },
    });
    for vk in mods.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: key_input(*vk, KEYEVENTF_KEYUP, 0),
            },
        });
    }
    send_inputs(&inputs)?;
    std::thread::sleep(std::time::Duration::from_millis(15));
    Ok(())
}

#[cfg(not(windows))]
fn press_vk_if_windows(_mods: &[u16], _main: u16) -> Result<(), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
fn press_vk(_vk: u16) -> Result<(), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

// -- screen capture --------------------------------------------------------

/// Persist a captured region next to the other vision artifacts
/// (`%TEMP%\unoone-vision`, same dir as camera snapshots and screen
/// captures — never inside the read-mostly vault package).
fn save_capture_png(width: u32, height: u32, raw: &[u8]) -> Result<ScreenCapture, String> {
    let png = crate::browser::encode_png_rgba(width, height, raw)
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    let path = crate::accessibility::write_vision_artifact("computer", "png", &png)?;
    Ok(ScreenCapture {
        path,
        width,
        height,
    })
}

#[cfg(windows)]
fn capture_box(x: i32, y: i32, w: i32, h: i32) -> Result<ScreenCapture, String> {
    if w <= 0 || h <= 0 {
        return Err("nothing visible to capture on this display".to_owned());
    }
    let screen = screenshots::Screen::from_point(x + w / 2, y + h / 2).or_else(|_| {
        screenshots::Screen::all()
            .map_err(|e| format!("No display is available for capture: {e}"))?
            .into_iter()
            .next()
            .ok_or_else(|| "No display is available for capture".to_owned())
    })?;
    let display = screen.display_info;
    let rel_x = (x - display.x).max(0);
    let rel_y = (y - display.y).max(0);
    let cap_w = (w as u32).min(display.width.saturating_sub(rel_x as u32).max(1));
    let cap_h = (h as u32).min(display.height.saturating_sub(rel_y as u32).max(1));
    if u64::from(cap_w) * u64::from(cap_h) > 16_777_216 {
        return Err("Capture too large. Zoom into a smaller region.".into());
    }
    let image = screen
        .capture_area(rel_x, rel_y, cap_w, cap_h)
        .map_err(|e| format!("Screen capture failed: {e}"))?;
    save_capture_png(image.width(), image.height(), image.as_raw())
}

/// Capture the on-screen region of the window matching `title` (focusing it
/// first so the game is on top), or the whole virtual screen when no title
/// is given. Returns the saved PNG path plus pixel dimensions. Reuses the
/// browser-lane capture idiom (screenshots::Screen::from_point →
/// capture_area).
#[cfg(windows)]
pub fn capture_for_reading(title: Option<&str>) -> Result<ScreenCapture, String> {
    let trimmed = title.map(str::trim).filter(|t| !t.is_empty());
    let mut target = None;
    let (x, y, w, h) = match trimmed {
        Some(title) => {
            let window = focus_window(title)?;
            let bounds = (window.left, window.top, window.width(), window.height());
            target = Some(window);
            bounds
        }
        None => {
            let (vs_x, vs_y, vs_w, vs_h) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            };
            (vs_x, vs_y, vs_w, vs_h)
        }
    };
    let frame = capture_box(x, y, w, h)?;
    match target {
        Some(window) => checked_frame(&window, frame),
        None => Ok(frame),
    }
}

/// Capture a stable native window identity after restoring and foregrounding
/// it.  Title-only capture remains supported for older turns, while newer
/// turns can survive title changes, minimization and reparenting by carrying
/// the observed `window_id` forward.
#[cfg(windows)]
pub fn capture_for_window_id(window_id: u64) -> Result<ScreenCapture, String> {
    let window = focus_window_by_id(window_id)?;
    let frame = capture_box(window.left, window.top, window.width(), window.height())?;
    checked_frame(&window, frame)
}

// Drop a targeted observation if it outlived its focused geometry.
#[cfg(windows)]
fn checked_frame(w: &WindowInfo, frame: ScreenCapture) -> Result<ScreenCapture, String> {
    let current = find_window_by_id(w.window_id);
    if current.is_some_and(|now| {
        exact_owner((w.window_id, w.process_id), (now.window_id, now.process_id))
            && (w.left, w.top, w.right, w.bottom) == (now.left, now.top, now.right, now.bottom)
            && (unsafe { GetForegroundWindow() } as usize as u64) == w.window_id
    }) {
        Ok(frame)
    } else {
        let _ = std::fs::remove_file(&frame.path);
        Err("Window changed or lost focus during capture; refresh the observation".into())
    }
}

/// Zoomed capture: a small region (~400px square) centered on the physical
/// pixel `(cx, cy)`, clamped inside the window matching `title` (or the
/// virtual screen). Accuracy mechanism for small targets: on a full-window
/// read the vision model's percent estimates carry tens-of-pixels of error
/// (a playing card's worth); on a 400px zoom the same percent error is a few
/// pixels, so a missed click can be located and corrected from the zoom read.
#[cfg(windows)]
pub fn capture_zoom(title: Option<&str>, cx: i32, cy: i32) -> Result<ScreenCapture, String> {
    const SIDE: i32 = 400;
    let trimmed = title.map(str::trim).filter(|t| !t.is_empty());
    let mut target = None;
    let (bx, by, bw, bh) = match trimmed {
        Some(title) => {
            let window = focus_window(title)?;
            let bounds = (window.left, window.top, window.width(), window.height());
            target = Some(window);
            bounds
        }
        None => {
            let (vs_x, vs_y, vs_w, vs_h) = unsafe {
                (
                    GetSystemMetrics(SM_XVIRTUALSCREEN),
                    GetSystemMetrics(SM_YVIRTUALSCREEN),
                    GetSystemMetrics(SM_CXVIRTUALSCREEN),
                    GetSystemMetrics(SM_CYVIRTUALSCREEN),
                )
            };
            (vs_x, vs_y, vs_w, vs_h)
        }
    };
    if bw <= 0 || bh <= 0 {
        return Err("nothing visible to capture on this display".to_owned());
    }
    let cx = cx.clamp(bx, bx + bw - 1);
    let cy = cy.clamp(by, by + bh - 1);
    let half = SIDE / 2;
    let zx = (cx - half).max(bx);
    let zy = (cy - half).max(by);
    let zw = SIDE.min(bx + bw - zx);
    let zh = SIDE.min(by + bh - zy);
    let frame = capture_box(zx, zy, zw, zh)?;
    match target {
        Some(window) => checked_frame(&window, frame),
        None => Ok(frame),
    }
}

/// Stable-identity variant of [`capture_zoom`]. Window titles can change
/// while a shell, browser tab, or game is active; the native window handle is
/// the durable target returned by list/focus/launch observations.
#[cfg(windows)]
pub fn capture_zoom_for_window_id(
    window_id: u64,
    cx: i32,
    cy: i32,
) -> Result<ScreenCapture, String> {
    const SIDE: i32 = 400;
    let window = focus_window_by_id(window_id)?;
    let (bx, by, bw, bh) = (window.left, window.top, window.width(), window.height());
    if bw <= 0 || bh <= 0 {
        return Err("nothing visible to capture in the target window".to_owned());
    }
    let cx = cx.clamp(bx, bx + bw - 1);
    let cy = cy.clamp(by, by + bh - 1);
    let half = SIDE / 2;
    let zx = (cx - half).max(bx);
    let zy = (cy - half).max(by);
    let zw = SIDE.min(bx + bw - zx);
    let zh = SIDE.min(by + bh - zy);
    let frame = capture_box(zx, zy, zw, zh)?;
    checked_frame(&window, frame)
}

#[cfg(not(windows))]
pub fn capture_for_reading(_title: Option<&str>) -> Result<ScreenCapture, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn capture_for_window_id(_window_id: u64) -> Result<ScreenCapture, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn capture_zoom(_title: Option<&str>, _cx: i32, _cy: i32) -> Result<ScreenCapture, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn capture_zoom_for_window_id(
    _window_id: u64,
    _cx: i32,
    _cy: i32,
) -> Result<ScreenCapture, String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

/// Return a compact, window-relative OCR map.  The existing OS OCR already
/// reads native controls and game labels quickly; exposing its word boxes
/// gives the model a deterministic coordinate for textual controls such as
/// Play, Start, Continue, OK and Menu without spending the single local
/// multimodal slot on a full scene description.
pub fn ocr_layout(capture: &ScreenCapture) -> Result<Option<String>, String> {
    let bytes = std::fs::read(&capture.path)
        .map_err(|error| format!("Failed to read capture for OCR layout: {error}"))?;
    let words = crate::windows_ocr::ocr_image_words(&bytes)?;
    if words.is_empty() || capture.width == 0 || capture.height == 0 {
        return Ok(None);
    }
    let width = capture.width as f32;
    let height = capture.height as f32;
    let mut lines = Vec::with_capacity(words.len() + 1);
    lines.push(format!(
        "Local OCR (no chat-model wait): {} text target(s) with window-relative boxes:",
        words.len()
    ));
    for word in words.into_iter().take(160) {
        let center_x = ((word.x + word.width / 2.0) / width * 100.0).clamp(0.0, 100.0);
        let center_y = ((word.y + word.height / 2.0) / height * 100.0).clamp(0.0, 100.0);
        let left = (word.x / width * 100.0).clamp(0.0, 100.0);
        let top = (word.y / height * 100.0).clamp(0.0, 100.0);
        let right = ((word.x + word.width) / width * 100.0).clamp(0.0, 100.0);
        let bottom = ((word.y + word.height) / height * 100.0).clamp(0.0, 100.0);
        lines.push(format!(
            "- {:?} center=({center_x:.1}%, {center_y:.1}%) box=({left:.1}%, {top:.1}%)..({right:.1}%, {bottom:.1}%)",
            word.text
        ));
    }
    Ok(Some(lines.join("\n")))
}

/// Find a visible OCR word in a stable target window and deliver one real OS
/// click at its center.  This is the universal text-control fallback for
/// visual/native apps and canvas games; it is deliberately bounded to the
/// current captured window and never invents a selector or screen position.
#[cfg(windows)]
pub fn click_text_in_window(
    window_id: Option<u64>,
    title: Option<&str>,
    target: &str,
) -> Result<(WindowInfo, i32, i32, String), String> {
    let needle = target.trim();
    if needle.is_empty() || needle.len() > 128 || needle.chars().any(char::is_control) {
        return Err("click_text requires a bounded non-empty target string".to_owned());
    }
    let window = match window_id.filter(|id| *id != 0) {
        Some(id) => focus_window_by_id(id)?,
        None => focus_window(title.ok_or_else(|| {
            "click_text needs a stable window_id or a current window title".to_owned()
        })?)?,
    };
    let (capture, pixels) = ocr_window_frame(&window)?;
    let words = recognize_frame(&capture, &pixels)?;
    let wanted = normalized_ocr_label(needle);
    let matches = find_ocr_phrases(&words, &wanted);
    if matches.len() > 1 {
        return Err(
            "Ambiguous OCR target; inspect the current window and choose a unique control."
                .to_owned(),
        );
    }
    let Some((left, top, right, bottom)) = matches.first().copied() else {
        return Err(format!(
            "Local OCR found no visible text matching {:?} in '{}'; no click was delivered. Use read_text to read displayed values, or obtain a fresh screen observation before choosing another control.",
            needle, window.title
        ));
    };
    let (x, y) = guarded_ocr_click(
        &window,
        &capture,
        pixels,
        (left, top, right, bottom),
        needle,
    )?;
    Ok((window, x, y, needle.to_owned()))
}

fn normalized_ocr_label(text: &str) -> Vec<String> {
    // Preserve signs, decimals, identifiers and script marks. Only tolerate
    // a sentence-final exclamation on ordinary alphabetic button captions.
    text.split_whitespace()
        .map(|token| {
            token
                .strip_suffix('!')
                .filter(|word| !word.is_empty() && word.chars().all(char::is_alphabetic))
                .unwrap_or(token)
                .to_lowercase()
        })
        .collect()
}

fn find_ocr_phrase(
    words: &[crate::windows_ocr::OcrTextBox],
    wanted: &[String],
) -> Option<(f32, f32, f32, f32)> {
    find_ocr_phrases(words, wanted).into_iter().next()
}

fn find_ocr_phrases(
    words: &[crate::windows_ocr::OcrTextBox],
    wanted: &[String],
) -> Vec<(f32, f32, f32, f32)> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut tokens = Vec::<(String, &crate::windows_ocr::OcrTextBox)>::new();
    for word in words {
        for token in normalized_ocr_label(&word.text) {
            tokens.push((token, word));
        }
    }
    for start in 0..tokens.len() {
        if tokens[start].0 != wanted[0] {
            continue;
        }
        let mut matched = 1usize;
        let mut right = tokens[start].1.x + tokens[start].1.width;
        while matched < wanted.len() && start + matched < tokens.len() {
            let previous = tokens[start + matched - 1].1;
            let next = tokens[start + matched].1;
            let gap = next.x - right;
            let max_gap = previous.height.max(next.height) * 1.5;
            if previous.line_index != next.line_index
                || gap > max_gap
                || tokens[start + matched].0 != wanted[matched]
            {
                break;
            }
            right = right.max(next.x + next.width);
            matched += 1;
        }
        if matched == wanted.len() {
            // A phrase inside a larger contiguous caption is not a control identity.
            let near = |left: &crate::windows_ocr::OcrTextBox,
                        right: &crate::windows_ocr::OcrTextBox| {
                left.line_index == right.line_index
                    && right.x - (left.x + left.width) <= left.height.max(right.height) * 1.5
            };
            if (start > 0 && near(tokens[start - 1].1, tokens[start].1))
                || (start + matched < tokens.len()
                    && near(tokens[start + matched - 1].1, tokens[start + matched].1))
            {
                continue;
            }
            let matched_boxes = &tokens[start..start + matched];
            let top = matched_boxes
                .iter()
                .map(|(_, word)| word.y)
                .fold(f32::INFINITY, f32::min);
            let bottom = matched_boxes
                .iter()
                .map(|(_, word)| word.y + word.height)
                .fold(f32::NEG_INFINITY, f32::max);
            let left = matched_boxes
                .iter()
                .map(|(_, word)| word.x)
                .fold(f32::INFINITY, f32::min);
            matches.push((left, top, right, bottom));
        }
    }
    matches
}

// A change to even one pixel near the control invalidates its identity.
// Outside it tolerate only one localized animation; scattered UI redraws fail closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Motion {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}
fn ocr_motion(
    first: &[u8],
    next: &[u8],
    size: (u32, u32),
    rect: (f32, f32, f32, f32),
) -> Result<Option<Motion>, &'static str> {
    let (w, h) = (size.0 as usize, size.1 as usize);
    let (l, t, r, b) = rect;
    if !(l >= 0. && t >= 0. && r > l && b > t && r <= w as f32 && b <= h as f32)
        || w.checked_mul(h).and_then(|v| v.checked_mul(4)) != Some(first.len())
        || first.len() != next.len()
    {
        return Err("Invalid OCR target geometry");
    }
    let margin = 48.max(((b - t) * 2.).ceil() as usize);
    let left = (l.floor() as usize).saturating_sub(margin);
    let top = (t.floor() as usize).saturating_sub(margin);
    let right = (r.ceil() as usize).saturating_add(margin);
    let bottom = (b.ceil() as usize).saturating_add(margin);
    let mut bounds = Motion {
        left: w,
        top: h,
        right: 0,
        bottom: 0,
    };
    let mut count = 0;
    for (y, (a, z)) in first
        .chunks_exact(w * 4)
        .zip(next.chunks_exact(w * 4))
        .enumerate()
    {
        if a == z {
            continue;
        }
        for (x, (p, q)) in a.chunks_exact(4).zip(z.chunks_exact(4)).enumerate() {
            if p == q {
                continue;
            }
            if x >= left && x < right && y >= top && y < bottom {
                return Err("OCR control or context changed; observe again");
            }
            count += 1;
            bounds.left = bounds.left.min(x);
            bounds.right = bounds.right.max(x + 1);
            bounds.top = bounds.top.min(y);
            bounds.bottom = bounds.bottom.max(y + 1);
            if count > w * h / 50
                || (bounds.right - bounds.left) * (bounds.bottom - bounds.top) > w * h / 8
            {
                return Err("Excessive screen motion; observe again");
            }
        }
    }
    Ok((count > 0).then_some(bounds))
}
fn motion_contained(prior: Option<Motion>, later: Option<Motion>) -> bool {
    match (prior, later) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(p), Some(n)) => {
            n.left >= p.left && n.top >= p.top && n.right <= p.right && n.bottom <= p.bottom
        }
    }
}
#[cfg(test)]
#[test]
fn control_pixels_and_context_are_mandatory() {
    let first = vec![0; 400 * 240 * 4];
    let mut next = first.clone();
    let check = |n: &[u8]| ocr_motion(&first, n, (400, 240), (100., 80., 155., 100.));
    assert_eq!(check(&first), Ok(None));
    next[4 * (85 * 400 + 135)] = 1;
    assert!(check(&next).is_err());
    next.fill(0);
    next[4 * (70 * 400 + 95)] = 1;
    assert!(check(&next).is_err());
    next.fill(0);
    for y in 80..96 {
        next[4 * (y * 400 + 330)] = 255;
    }
    let blink = check(&next).unwrap();
    assert!(blink.is_some());
    assert!(motion_contained(blink, blink));
    assert!(!motion_contained(None, blink));
    next.fill(0);
    for y in 72..104 {
        next[4 * (y * 400 + 320)..4 * (y * 400 + 352)].fill(55);
    }
    let spinner = check(&next).unwrap();
    assert!(motion_contained(spinner, blink));
    assert!(!motion_contained(blink, spinner));
    next[4 * (225 * 400 + 10)] = 1;
    assert!(check(&next).is_err());
    next.fill(255);
    assert!(check(&next).is_err());
    assert!(check(&first[1..]).is_err());
    assert!(ocr_motion(&first, &first, (400, 240), (1., 0., f32::NAN, 8.)).is_err());
}

/// In-memory only; do not leave either click-validation frame in TEMP.
#[cfg(windows)]
fn ocr_window_frame(window: &WindowInfo) -> Result<(ScreenCapture, Vec<u8>), String> {
    let (w, h) = (window.width(), window.height());
    if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 16_777_216 {
        return Err("Unsupported OCR viewport".into());
    }
    let screen = screenshots::Screen::from_point(window.left, window.top)
        .map_err(|_| "Unknown target monitor")?;
    let d = screen.display_info;
    if window.left < d.x
        || window.top < d.y
        || window.right > d.x.saturating_add(d.width as i32)
        || window.bottom > d.y.saturating_add(d.height as i32)
    {
        return Err("Target must be fully visible on one display".into());
    }
    let image = screen
        .capture_area(window.left - d.x, window.top - d.y, w as u32, h as u32)
        .map_err(|_| "Cannot capture target")?;
    if image.width() != w as u32 || image.height() != h as u32 {
        return Err("Capture geometry mismatch".into());
    }
    Ok((
        ScreenCapture {
            path: String::new(),
            width: image.width(),
            height: image.height(),
        },
        image.into_raw(),
    ))
}

#[cfg(windows)]
fn recognize_frame(
    frame: &ScreenCapture,
    rgba: &[u8],
) -> Result<Vec<crate::windows_ocr::OcrTextBox>, String> {
    let bytes = crate::browser::encode_png_rgba(frame.width, frame.height, rgba)
        .map_err(|_| "OCR encoding failed")?;
    crate::windows_ocr::ocr_image_words(&bytes)
}

#[cfg(windows)]
fn guarded_ocr_click(
    window: &WindowInfo,
    capture: &ScreenCapture,
    first: Vec<u8>,
    rect: (f32, f32, f32, f32),
    needle: &str,
) -> Result<(i32, i32), String> {
    let (left, top, right, bottom) = rect;
    let x = window
        .left
        .checked_add(((left + right) / 2.).round() as i32)
        .ok_or("Invalid OCR x")?;
    let y = window
        .top
        .checked_add(((top + bottom) / 2.).round() as i32)
        .ok_or("Invalid OCR y")?;
    let size = (capture.width, capture.height);
    check_ocr_target(window, capture, x, y)?;
    let (fresh, second) = ocr_window_frame(window)?;
    let motion = ocr_motion(&first, &second, size, rect)?;
    drop(first);
    if motion.is_some() {
        // A second copy elsewhere must not turn a once-unique match into an ambiguous action.
        let words = recognize_frame(&fresh, &second)?;
        if find_ocr_phrases(&words, &normalized_ocr_label(needle)).as_slice() != [rect] {
            return Err("OCR target no longer unique and stationary; observe again".into());
        }
    }
    check_ocr_target(window, &fresh, x, y)?;
    click_with_check(x, y, "left", false, || {
        let (last, pixels) = ocr_window_frame(window)?;
        let later = ocr_motion(&second, &pixels, size, rect)?;
        if !motion_contained(motion, later) {
            return Err("New screen movement before input; observe again".into());
        }
        let mut point = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut point) } == 0 || (point.x, point.y) != (x, y) {
            return Err("Pointer moved; no click sent".into());
        }
        check_ocr_target(window, &last, x, y)
    })?;
    Ok((x, y))
}

/// Discard stale OCR coordinates when focus, process, position or display changed.
#[cfg(windows)]
fn check_ocr_target(w: &WindowInfo, image: &ScreenCapture, x: i32, y: i32) -> Result<(), String> {
    let now = find_window_by_id(w.window_id).ok_or("Window no longer present")?;
    let d = screenshots::Screen::from_point(x, y)
        .map_err(|_| "No display at target")?
        .display_info;
    let hit = unsafe { WindowFromPoint(POINT { x, y }) };
    if hit.is_null()
        || (unsafe { GetAncestor(hit, GA_ROOT) } as usize as u64) != w.window_id
        || now.title != w.title
        || now.process_id != w.process_id
        || (w.left, w.top, w.right, w.bottom) != (now.left, now.top, now.right, now.bottom)
        || (unsafe { GetForegroundWindow() } as usize as u64) != w.window_id
        || image.width as i32 != w.width()
        || image.height as i32 != w.height()
        || w.left < d.x
        || w.top < d.y
        || w.right > d.x.saturating_add(d.width as i32)
        || w.bottom > d.y.saturating_add(d.height as i32)
        || !(w.left..w.right).contains(&x)
        || !(w.top..w.bottom).contains(&y)
    {
        return Err(
            "Window moved, lost focus or spans a display boundary. Refresh before input.".into(),
        );
    }
    Ok(())
}

/// Click a unique, exact OCR label in a window identified by its current
/// HWND. Safe blocker recovery uses this stricter form so two visible "Close"
/// labels cannot silently select the first one.
#[cfg(windows)]
pub fn click_unique_text_in_window(
    window_id: u64,
    target: &str,
) -> Result<(WindowInfo, i32, i32, String), String> {
    let needle = target.trim();
    if needle.is_empty() || needle.len() > 128 || needle.chars().any(char::is_control) {
        return Err("recovery label must be a bounded non-empty string".to_owned());
    }
    let window = focus_window_by_id(window_id)?;
    let (capture, pixels) = ocr_window_frame(&window)?;
    let words = recognize_frame(&capture, &pixels)?;
    let matches = find_ocr_phrases(&words, &normalized_ocr_label(needle));
    let (left, top, right, bottom) = match matches.as_slice() {
        [only] => *only,
        [] => {
            return Err(format!(
                "Local OCR found no visible text matching {:?} in '{}'; no recovery click was delivered.",
                needle, window.title
            ))
        }
        _ => {
            return Err(format!(
                "Local OCR found {} visible matches for {:?} in '{}'; recovery refused because the target is ambiguous.",
                matches.len(), needle, window.title
            ))
        }
    };
    let (x, y) = guarded_ocr_click(
        &window,
        &capture,
        pixels,
        (left, top, right, bottom),
        needle,
    )?;
    Ok((window, x, y, needle.to_owned()))
}

#[cfg(not(windows))]
pub fn click_unique_text_in_window(
    _window_id: u64,
    _target: &str,
) -> Result<(WindowInfo, i32, i32, String), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

#[cfg(not(windows))]
pub fn click_text_in_window(
    _window_id: Option<u64>,
    _title: Option<&str>,
    _target: &str,
) -> Result<(WindowInfo, i32, i32, String), String> {
    Err("Desktop computer use is a Windows lane".to_owned())
}

// -- vision (screenshot → text) ---------------------------------------------

/// The vision read mode for a capture: `ReadText` transcribes every visible
/// string (scores, move lists, menus); `Describe` produces a spatial map an
/// operator without eyes can click from (percent coordinates for every
/// actionable item).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionMode {
    ReadText,
    Describe,
}

impl VisionMode {
    /// Keep auxiliary screen reads short so a slow local model cannot consume
    /// the whole interactive inference budget. Text-bearing Windows surfaces
    /// normally use OS OCR before this multimodal fallback; the larger budget
    /// is reserved for visual board maps and canvas controls.
    fn max_output_tokens(self) -> u32 {
        match self {
            VisionMode::ReadText => 384,
            VisionMode::Describe => 640,
        }
    }

    fn completion_text(self, text: String, finish_reason: Option<&str>) -> String {
        if finish_reason == Some("length") {
            format!(
                "{}\n[Partial screen read: the vision output reached its {}-token limit.]",
                text.trim(),
                self.max_output_tokens(),
            )
        } else {
            text
        }
    }

    fn prompt(self) -> (&'static str, &'static str) {
        match self {
            VisionMode::ReadText => (
                "You are an OCR assistant. Transcribe ALL text visible in the image exactly as \
                 written. Preserve layout (line order, columns). If the image looks like a game, \
                 include the score, turn indicator, status messages and every menu label. Output \
                 ONLY the transcribed text.",
                "Transcribe all text in this screenshot, top to bottom.",
            ),
            VisionMode::Describe => (
                "You are describing a screenshot of a computer application for an operator who \
                 CANNOT see it and will click on it with coordinates. Describe precisely: (1) \
                 what application or game this is; (2) the layout — name each region and where \
                 it is (top-left, centre, bottom-right, ...); (3) all visible text with its \
                 location; (4) EVERY button, card, piece, cell or clickable item with an \
                 approximate position expressed as a percentage of the image width and height, \
                 in the form (x%, y%) with ONE decimal place, e.g. (12.5%, 34.0%) — a whole-\
                 number estimate can miss a small target entirely; (5) if this is a board/card \
                 game: report columns from LEFT to RIGHT numbered, the count of cards in each \
                 column, and the top face-up card of each column with its (x%, y%) — the x% \
                 must reflect that column's slot, and the card's y% its vertical centre; \
                 (6) the current state — score, moves/time counters, whose turn, which moves \
                 look legal. Every percentage must be your best estimate of that item's exact \
                 centre; be compact.",
                "Map this screen for me: what is on it and where.",
            ),
        }
    }
}

// Do not queue stale screenshots behind another auxiliary read. This gate
// covers vision only; it neither owns nor resets the server's chat slot.
mod vision_slot {
    use std::sync::atomic::{AtomicBool, Ordering};

    static BUSY: AtomicBool = AtomicBool::new(false);
    pub(super) struct Permit(());

    pub(super) fn acquire() -> Result<Permit, &'static str> {
        BUSY.compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Permit(()))
            .map_err(|_| "Screen reading is busy; wait for the current read, then capture again.")
    }

    impl Drop for Permit {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::Release);
        }
    }

    #[test]
    fn rejects_queue_and_recovers_on_cancellation() {
        let permit = acquire().unwrap();
        let pending = async move {
            let _permit = permit;
            std::future::pending::<()>().await;
        };
        assert!(acquire().is_err());
        drop(pending);
        assert!(acquire().is_ok());
    }
}

/// One screenshot → text via the local Gemma mmproj (llama-server). Async
/// like its siblings in accessibility.rs; the tool wrapper hops this onto a
/// dedicated OS thread so a sync Tool::execute never blocks a tokio worker.
pub async fn vision_to_text(
    app: &tauri::AppHandle,
    capture: &ScreenCapture,
    mode: VisionMode,
) -> Result<String, String> {
    // The harness normally tries local OCR first, then invokes this model
    // helper on a miss. A selected OCR pack is binding, including on failure.
    #[cfg(windows)]
    if mode == VisionMode::ReadText && crate::windows_ocr::portable_selected() {
        return Err("Selected offline OCR did not yield text; check the verified language pack or crop the image. No model transcription requested.".into());
    }
    let _permit = vision_slot::acquire()?;
    let path = std::path::PathBuf::from(&capture.path);
    if !path.exists() {
        return Err(format!("Capture file not found: {}", capture.path));
    }
    let image_bytes = std::fs::read(&path).map_err(|e| format!("Failed to read capture: {e}"))?;
    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&image_bytes);
    let (system_prompt, user_prompt) = mode.prompt();
    let request = crate::llama::InferenceRequest {
        prompt: String::new(),
        system_prompt: Some(system_prompt.to_owned()),
        conversation_history: vec![crate::llama::ConversationTurn {
            role: "user".to_owned(),
            content: crate::llama::Content::with_image(user_prompt, &image_base64, "image/png"),
            tool_calls: None,
            tool_call_id: None,
        }],
        max_tokens: Some(mode.max_output_tokens()),
        temperature: Some(0.1),
        stop_sequences: None,
        tools: None,
        disable_reasoning: Some(true),
        context_budget: None,
    };
    let state = app.state::<crate::llama::ModelManagerState>();
    // One deadline covers manager contention and the entire HTTP completion.
    // Drop the request future on timeout; never spawn a detached inference or
    // cancel unrelated chat work. Release the manager lock before inference.
    let response = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        let manager = state
            .manager
            .lock()
            .await
            .as_ref()
            .cloned()
            .ok_or("The model is not running yet — screen reading needs the local model. Start it and try again.")?;
        manager
            .send_active_completion(&state, &request)
            .await
            .map_err(|e| format!("Screen reading inference failed: {e}"))
    })
    .await
    .map_err(|_| "Screen reading timed out after 15 seconds. No reliable observation; capture a smaller region or try local OCR.")??;
    if response.text.trim().is_empty() {
        return Err(format!(
            "The vision model returned no text{} — try reading the screen again.",
            response
                .reasoning
                .as_ref()
                .map(|r| format!(" (its reasoning consumed the budget: {} chars)", r.len()))
                .unwrap_or_default()
        ));
    }
    Ok(mode.completion_text(response.text, response.finish_reason.as_deref()))
}

// -- tests -----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn process_window_attribution_requires_same_process_or_ancestry() {
        let parents = std::collections::HashMap::from([
            (20, 10),
            (30, 20),
            (40, 10),
            (50, 999),
            (60, 61),
            (61, 60),
        ]);
        assert!(process_ids_related_in_map(10, 30, &parents));
        assert!(process_ids_related_in_map(30, 10, &parents));
        assert!(!process_ids_related_in_map(30, 40, &parents));
        assert!(!process_ids_related_in_map(30, 50, &parents));
        assert!(!process_ids_related_in_map(60, 62, &parents));
        assert!(process_ids_related_in_map(30, 30, &parents));
    }

    #[test]
    fn ocr_click_labels_require_exact_normalized_words() {
        assert_eq!(normalized_ocr_label("Play!"), normalized_ocr_label("play"));
        assert_ne!(
            normalized_ocr_label("Play Store"),
            normalized_ocr_label("Play")
        );
        assert_ne!(normalized_ocr_label("Replay"), normalized_ocr_label("Play"));
        assert_ne!(
            normalized_ocr_label("Skip ad"),
            normalized_ocr_label("Skip")
        );
    }

    #[test]
    fn ocr_click_matches_exact_multiword_labels_only_on_one_line() {
        let words = [
            crate::windows_ocr::OcrTextBox {
                text: "New".to_owned(),
                line_index: 0,
                x: 10.0,
                y: 20.0,
                width: 24.0,
                height: 12.0,
            },
            crate::windows_ocr::OcrTextBox {
                text: "Game".to_owned(),
                line_index: 0,
                x: 37.0,
                y: 20.0,
                width: 34.0,
                height: 12.0,
            },
            crate::windows_ocr::OcrTextBox {
                text: "Play".to_owned(),
                line_index: 1,
                x: 10.0,
                y: 48.0,
                width: 28.0,
                height: 12.0,
            },
            crate::windows_ocr::OcrTextBox {
                text: "Now".to_owned(),
                line_index: 1,
                x: 120.0,
                y: 48.0,
                width: 28.0,
                height: 12.0,
            },
        ];
        assert_eq!(
            find_ocr_phrase(&words, &normalized_ocr_label("NEW game")),
            Some((10.0, 20.0, 71.0, 32.0))
        );
        assert_eq!(
            find_ocr_phrase(&words, &normalized_ocr_label("Play Now")),
            None
        );
        assert_eq!(
            find_ocr_phrase(&words, &normalized_ocr_label("Replay")),
            None
        );
    }

    #[test]
    fn unique_ocr_phrase_refuses_duplicate_safe_dismissal_labels() {
        let words = [
            crate::windows_ocr::OcrTextBox {
                text: "Close".to_owned(),
                line_index: 0,
                x: 10.0,
                y: 10.0,
                width: 40.0,
                height: 16.0,
            },
            crate::windows_ocr::OcrTextBox {
                text: "Close".to_owned(),
                line_index: 1,
                x: 80.0,
                y: 90.0,
                width: 40.0,
                height: 16.0,
            },
        ];
        assert_eq!(
            find_ocr_phrases(&words, &normalized_ocr_label("Close")).len(),
            2
        );
    }

    #[test]
    fn key_names_map_to_expected_virtual_keys() {
        assert_eq!(key_name_to_vk("enter"), Some(0x0D));
        assert_eq!(key_name_to_vk("return"), Some(0x0D));
        assert_eq!(key_name_to_vk("tab"), Some(0x09));
        assert_eq!(key_name_to_vk("space"), Some(0x20));
        assert_eq!(key_name_to_vk("escape"), Some(0x1B));
        assert_eq!(key_name_to_vk("esc"), Some(0x1B));
        assert_eq!(key_name_to_vk("up"), Some(0x26));
        assert_eq!(key_name_to_vk("down"), Some(0x28));
        assert_eq!(key_name_to_vk("left"), Some(0x25));
        assert_eq!(key_name_to_vk("right"), Some(0x27));
        assert_eq!(key_name_to_vk("delete"), Some(0x2E));
        assert_eq!(key_name_to_vk("del"), Some(0x2E));
        assert_eq!(key_name_to_vk("shift"), Some(0x10));
        assert_eq!(key_name_to_vk("Shift_L"), Some(0x10));
        assert_eq!(key_name_to_vk("ctrl"), Some(0x11));
        assert_eq!(key_name_to_vk("Control_L"), Some(0x11));
        assert_eq!(key_name_to_vk("alt"), Some(0x12));
        assert_eq!(key_name_to_vk("a"), Some(0x41));
        assert_eq!(key_name_to_vk("A"), Some(0x41)); // case-insensitive; VK codes are uppercase-ASCII
        assert_eq!(key_name_to_vk("s"), Some(0x53));
        assert_eq!(key_name_to_vk("t"), Some(0x54));
        assert_eq!(key_name_to_vk("7"), Some(0x37));
        assert_eq!(key_name_to_vk("f5"), Some(0x74));
        assert_eq!(key_name_to_vk("f12"), Some(0x7B));
        assert_eq!(key_name_to_vk("f13"), None);
        assert_eq!(key_name_to_vk("numpad3"), Some(0x63));
        assert_eq!(key_name_to_vk(""), None);
        assert_eq!(key_name_to_vk("banana"), None);
    }

    #[test]
    fn chords_decompose_into_modifiers_and_main_key() {
        assert_eq!(parse_chord("ctrl+s"), Some((vec![0x11], 0x53)));
        assert_eq!(parse_chord("Control_L+l"), Some((vec![0x11], 0x4C)));
        assert_eq!(parse_chord("ctrl+shift+t"), Some((vec![0x11, 0x10], 0x54)));
        assert_eq!(parse_chord("alt+f4"), Some((vec![0x12], 0x73)));
        assert_eq!(parse_chord("enter"), Some((vec![], 0x0D)));
        // Duplicate modifiers collapse.
        assert_eq!(parse_chord("ctrl+ctrl+a"), Some((vec![0x11], 0x41)));
        // Only real modifiers may be held: "s+a" is not a chord.
        assert_eq!(parse_chord("s+a"), None);
        assert_eq!(parse_chord(""), None);
        assert_eq!(parse_chord("ctrl+"), None);
    }

    #[test]
    fn absolute_coordinates_fall_inside_the_16bit_arena() {
        let (nx, ny) = to_absolute(0, 0);
        assert!((0..=65535).contains(&nx));
        assert!((0..=65535).contains(&ny));
        let (nx, ny) = to_absolute(1920, 1080);
        assert!((0..=65535).contains(&nx) && (0..=65535).contains(&ny));
        // A pixel left of the virtual screen clamps into the arena.
        let (nx, _) = to_absolute(-50, 500);
        assert_eq!(nx, 0);
    }

    #[test]
    fn vision_mode_prompts_carry_the_operating_contracts() {
        let (ocr_system, ocr_user) = VisionMode::ReadText.prompt();
        let (describe_system, _describe_user) = VisionMode::Describe.prompt();
        assert!(ocr_system.contains("Transcribe ALL text"));
        assert!(!ocr_user.is_empty());
        assert!(describe_system.contains("percentage"));
        assert!(describe_system.contains("CANNOT see"));
        // Precision contract: fractional percentages (whole-number estimates
        // can miss a card-sized target) and the column-anchored board map.
        assert!(describe_system.contains("ONE decimal place"));
        assert!(describe_system.contains("columns from LEFT to RIGHT"));
        assert_ne!(ocr_system, describe_system);
        assert_eq!(VisionMode::ReadText.max_output_tokens(), 384);
        assert_eq!(VisionMode::Describe.max_output_tokens(), 640);
        assert!(VisionMode::Describe.max_output_tokens() < 1536);
        let partial = VisionMode::Describe.completion_text("board state".into(), Some("length"));
        assert!(partial.starts_with("board state\n[Partial screen read:"));
        assert!(partial.contains("640-token limit"));
        assert_eq!(
            VisionMode::ReadText.completion_text("text".into(), Some("stop")),
            "text"
        );
    }

    #[test]
    fn type_text_rejects_empty_and_oversized() {
        assert!(type_text("").is_err());
        assert!(type_text(&"x".repeat(30_000)).is_err());
        // Real injection is never attempted in tests (input into a test run
        // would type into whatever has focus); the arg contract is all this
        // suite verifies.
    }

    #[test]
    fn shell_window_aliases_survive_terminal_title_changes() {
        assert!(window_query_matches(
            "command prompt",
            r"C:\Windows\System32\cmd.exe"
        ));
        assert!(window_query_matches("cmd", "Windows Terminal"));
        assert!(window_query_matches("powershell", "Windows PowerShell"));
        assert!(!window_query_matches("command prompt", "Solitaire"));
    }

    #[test]
    fn accessibility_companion_ids_are_not_launch_targets() {
        assert!(is_accessibility_app_user_model_id(
            "Contoso.Game_8wekyb3d8bbwe!Accessibility_8wekyb3d8bbwe"
        ));
        assert!(is_accessibility_app_user_model_id(
            "Contoso.Game_8wekyb3d8bbwe!Accessibility"
        ));
        assert!(!is_accessibility_app_user_model_id(
            "Contoso.Game_8wekyb3d8bbwe!App"
        ));
    }
}
