//! Universal Windows icon fix (owner directive 2026-11-07: "I told you to fix
//! this icon issue universally").
//!
//! Failure mode, live-observed twice: Task View / Alt-Tab renders the app's
//! tile with a stale or generic icon after a deploy replaces the exe (same
//! path, new bytes) or after a Windows session round-trip, even though every
//! binary carries the REAL 7-size UnoOne icon resource (byte-verified in
//! diagnostics/acceptance-2026-10-31-assistant/icon-payload-check.ps1). The
//! deploy script's `ie4uinit -ClearIconCache` refresh is not sufficient — the
//! defect recurred after it ran.
//!
//! The universal fix has two legs, both automatic, neither requiring the user
//! to do anything:
//!  1. PIN every window's icon from the icon bytes embedded at build time
//!     (`app.default_window_icon()`) — the window's HICON then comes from
//!     our own bytes on every launch and after every unlock, immune to any
//!     shell cache keyed by exe path.
//!  2. After the exe CONTENT changes (deploy), nudge the shell with a
//!     non-disruptive `SHChangeNotify(SHCNE_ASSOCCHANGED)` so taskbar /
//!     Task View / shortcut tiles re-read the icon from the new exe. Guarded
//!     by an exe fingerprint file so normal launches never flicker the shell.

use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};

/// Pin the icon of EVERY live webview window from the build-embedded bytes.
/// Called from setup (each launch) and from every unlock path (the window
/// may be re-shown after a lock round-trip) — always cheap, always safe.
pub fn pin_app_window_icons(app: &AppHandle) {
    let Some(icon) = app.default_window_icon() else {
        return;
    };
    #[cfg(windows)]
    let taskbar_icon = taskbar_icon_handle();
    for (_label, window) in app.webview_windows() {
        let _ = window.set_icon(icon.clone());
        // Tauri's set_icon maps to WM_SETICON/ICON_SMALL on Windows. The
        // taskbar uses the independent ICON_BIG value, so pin that explicitly
        // from this executable's embedded icon resource as well.
        #[cfg(windows)]
        if let Some(icon) = taskbar_icon {
            if let Ok(hwnd) = window.hwnd() {
                use windows_sys::Win32::UI::WindowsAndMessaging::{
                    SendMessageW, ICON_BIG, WM_SETICON,
                };
                unsafe {
                    SendMessageW(hwnd.0 as _, WM_SETICON, ICON_BIG as usize, icon as isize);
                }
            }
        }
    }
}

/// Extract and retain this executable's first large icon for the process
/// lifetime. A taskbar window keeps the HICON handle after WM_SETICON; caching
/// it avoids leaking a new USER handle on every unlock/re-pin cycle.
#[cfg(windows)]
fn taskbar_icon_handle() -> Option<isize> {
    static TASKBAR_ICON: OnceLock<isize> = OnceLock::new();
    if let Some(icon) = TASKBAR_ICON.get() {
        return (*icon != 0).then_some(*icon);
    }

    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{UI::Shell::ExtractIconExW, UI::WindowsAndMessaging::DestroyIcon};

    let exe = std::env::current_exe().ok()?;
    let exe_wide: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut large = ptr::null_mut();
    let mut small = ptr::null_mut();
    let count = unsafe { ExtractIconExW(exe_wide.as_ptr(), 0, &mut large, &mut small, 1) };
    if count == 0 || large.is_null() {
        if !small.is_null() {
            unsafe { DestroyIcon(small) };
        }
        return None;
    }

    if !small.is_null() && small != large {
        unsafe { DestroyIcon(small) };
    }
    let handle = large as isize;
    match TASKBAR_ICON.set(handle) {
        Ok(()) => Some(handle),
        Err(_) => {
            // Another unlock/re-pin raced the first extraction. Keep the
            // winning process-lifetime handle and release this duplicate.
            unsafe { DestroyIcon(large) };
            TASKBAR_ICON.get().copied().filter(|value| *value != 0)
        }
    }
}

/// Non-disruptive shell icon refresh, applied ONLY when the exe content
/// changed since the last pinned fingerprint (i.e. right after a deploy).
/// The manifest script's `ie4uinit` probe showed -ClearIconCache alone does
/// not stick on Windows 11; the documented refresh surface on modern shells
/// is `SHChangeNotify`.
/// The launch wedge cure (2026-11-13, live-root-caused): this routine used to
/// run synchronously in the Tauri setup closure — ON THE MAIN THREAD — and on
/// every launch it read the whole ~36 MB exe and SHA-256'd it before the
/// state compare, then broadcast SHCNE_ASSOCCHANGED. On the first boots of a
/// freshly staged exe, Defender's file filter is still scanning the new
/// binary, so that innocent read blocked the main thread on the filter lock:
/// the boot wedge reproduced three times at onset ≈3.46 s (2 / 16 / 17 s,
/// self-healed, main thread captured in NtWaitForAlertByThreadId at onset).
/// The whole job therefore runs on a named worker thread now — boot stays
/// clean, and a failed spawn of the refresh only re-runs it next launch.
pub fn refresh_shell_icons_if_exe_changed(app: &AppHandle) {
    let app = app.clone();
    let _ = std::thread::Builder::new()
        .name("unoone-shell-icon-refresh".to_string())
        .spawn(move || {
            let exe = match std::env::current_exe() {
                Ok(e) => e,
                Err(_) => return,
            };
            let fingerprint = match exe_fingerprint(&exe) {
                Some(f) => f,
                None => return,
            };
            let state_file = match app
                .path()
                .app_local_data_dir()
                .map(|d| d.join("pinned-exe-icon.state"))
            {
                Ok(f) => f,
                Err(_) => return,
            };
            let previous = std::fs::read_to_string(&state_file).ok();
            if previous.as_deref() != Some(fingerprint.as_str()) {
                shell_refresh();
                // Best-effort persistence; a failed write only re-runs the
                // refresh next launch, which is harmless.
                let _ = std::fs::create_dir_all(
                    state_file.parent().unwrap_or(std::path::Path::new(".")),
                );
                let _ = std::fs::write(&state_file, &fingerprint);
            }
        });
}

fn exe_fingerprint(path: &std::path::Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Some(format!("{:x}", hasher.finalize()))
}

/// SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, 0, 0) — the standard
/// non-disruptive "file-association / icon caches changed" signal. No
/// explorer restart, no user-visible action.
///
/// 2026-11-13 hardening (owner reported the icon changed AGAIN on a new
/// exe): live bit-level measurement proved ASSOCCHANGED alone leaves tiles
/// stale on Windows 11 (window icon was bit-correct while shell tiles were
/// not), and `ie4uinit -ClearIconCache` was already known insufficient —
/// so the refresh now fires BOTH documented surfaces: the SHChangeNotify
/// signal plus a detached `ie4uinit -show` (the modern refresh switch).
/// Neither disturbs the session; both are cheap and idempotent.
fn shell_refresh() {
    #[cfg(windows)]
    unsafe {
        // SHCNE_ASSOCCHANGED = 0x08000000, SHCNF_IDLIST = 0x0000.
        extern "system" {
            fn SHChangeNotify(
                id: i32,
                flags: u32,
                item1: *mut core::ffi::c_void,
                item2: *mut core::ffi::c_void,
            );
        }
        SHChangeNotify(
            0x0800_0000,
            0x0000,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        // Second leg: `ie4uinit -show` refreshes the shell icon DB used by
        // Start / Task View / shortcut tiles. Fire-and-forget; a failed
        // spawn only means the first leg runs alone (pre-hardening state).
        use std::os::windows::process::CommandExt as _;
        let _ = std::process::Command::new("ie4uinit.exe")
            .arg("-show")
            .creation_flags(0x0000_0800) // CREATE_NO_WINDOW
            .spawn();
    }
    #[cfg(not(windows))]
    {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_fingerprint_tracks_content_not_path_or_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("app.exe");
        std::fs::write(&a, b"hello unoone").unwrap();
        let fa = exe_fingerprint(&a).unwrap();
        // Same path, different bytes (a deploy) → different fingerprint.
        std::fs::write(&a, b"hello unoone v2").unwrap();
        let fb = exe_fingerprint(&a).unwrap();
        assert_ne!(fa, fb);
        // A different path with the same content → same fingerprint, so a
        // relocated package does not trip a pointless shell flicker.
        let b = dir.path().join("elsewhere.exe");
        std::fs::write(&b, b"hello unoone v2").unwrap();
        assert_eq!(fb, exe_fingerprint(&b).unwrap());
    }
}
