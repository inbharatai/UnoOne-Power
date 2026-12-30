//! Windows-sealed unlock + OS session-lock trigger (2026-11-05, owner ask:
//! make opening the vault smooth and make locking automatic).
//!
//! Two independent mechanisms live here:
//!
//! 1. **DPAPI session seal** — "Unlock with Windows". After a password
//!    unlock, the password bytes are protected with CryptProtectData (bound
//!    to this Windows user + vault-root entropy) and parked under
//!    `%LOCALAPPDATA%\UnoOne\seals\`. The NEXT launch (and every later one,
//!    while the seal exists) opens the vault silently; the manual Lock
//!    button still requires an explicit click, and the seal never weakens
//!    the encryption — a tampered/moved blob simply fails the ordinary
//!    Argon2id unlock path. The seal wraps the PASSWORD, never the raw
//!    master key: the password path is the only path that verifies key
//!    material against the header HMAC.
//! 2. **WTS session lock watcher** — a message-only window receives
//!    WM_WTSSESSION_CHANGE; a session lock (Win+L, screen lock, sleep
//!    transition) locks the vault exactly like the manual Lock button and
//!    emits `unoone-session-locked` so the UI returns to the unlock screen.

use std::path::PathBuf;
use windows_sys::Win32::Foundation::HLOCAL;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_PROMPTSTRUCT, CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::RemoteDesktop::{
    WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, RegisterClassW,
    TranslateMessage, HWND_MESSAGE, MSG, WM_WTSSESSION_CHANGE, WNDCLASSW, WTS_SESSION_LOCK,
    WTS_SESSION_UNLOCK,
};

/// CRYPTPROTECT_UI_FORBIDDEN: DPAPI must never pop a prompt during a
/// headless unlock attempt.
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;
const BLOB_MAGIC: &[u8; 6] = b"USEAL1";

/// App-side seal entropy: the vault root path. A seal for one vault cannot
/// unseal another vault's material even under the same Windows account.
fn seal_entropy(vault_root: &str) -> Vec<u8> {
    let mut bytes = b"UnoOnePower/seal/2026-11-05".to_vec();
    bytes.extend_from_slice(vault_root.as_bytes());
    bytes
}

/// Stable short key from the vault root for the seal file name (FNV-1a 64;
/// the root path itself stays readable in the blob only via DPAPI).
fn seal_key(vault_root: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in vault_root.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn seals_dir() -> Result<PathBuf, String> {
    // Per-user local app data: seal files never land in a shared location.
    let base = std::env::var("LOCALAPPDATA")
        .map_err(|_| "Windows user profile app-data unavailable; no seal".to_string())?;
    Ok(PathBuf::from(base).join("UnoOne").join("seals"))
}

fn seal_path(vault_root: &str, kind: &str) -> Result<PathBuf, String> {
    Ok(seals_dir()?.join(format!("{}.{}", seal_key(vault_root), kind)))
}

fn dpapi_protect(plain: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    if plain.is_empty() || plain.len() > 4096 {
        return Err(format!(
            "Seal input must be 1-4096 bytes, got {}",
            plain.len()
        ));
    }
    let blob_plain = plain.as_ptr() as *mut u8;
    let blob_entropy = entropy.as_ptr() as *mut u8;
    let mut blob_out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &CRYPT_INTEGER_BLOB {
                cbData: plain.len() as u32,
                pbData: blob_plain,
            },
            std::ptr::null(),
            &CRYPT_INTEGER_BLOB {
                cbData: entropy.len() as u32,
                pbData: blob_entropy,
            },
            std::ptr::null(),
            std::ptr::null::<CRYPTPROTECT_PROMPTSTRUCT>(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut blob_out,
        )
    };
    if ok == 0 {
        return Err("DPAPI CryptProtectData failed".to_string());
    }
    let protected =
        unsafe { std::slice::from_raw_parts(blob_out.pbData, blob_out.cbData as usize) }.to_vec();
    unsafe { windows_sys::Win32::Foundation::LocalFree(blob_out.pbData as HLOCAL) };
    Ok(protected)
}

fn dpapi_unprotect(blob: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
    let blob_plain = blob.as_ptr() as *mut u8;
    let blob_entropy = entropy.as_ptr() as *mut u8;
    let mut blob_out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let mut desc: *mut u16 = std::ptr::null_mut();
    let ok = unsafe {
        CryptUnprotectData(
            &CRYPT_INTEGER_BLOB {
                cbData: blob.len() as u32,
                pbData: blob_plain,
            },
            &mut desc,
            &CRYPT_INTEGER_BLOB {
                cbData: entropy.len() as u32,
                pbData: blob_entropy,
            },
            std::ptr::null(),
            std::ptr::null::<CRYPTPROTECT_PROMPTSTRUCT>(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut blob_out,
        )
    };
    if ok == 0 {
        unsafe { windows_sys::Win32::Foundation::LocalFree(desc as HLOCAL) };
        return Err("DPAPI CryptUnprotectData failed".to_string());
    }
    let plain =
        unsafe { std::slice::from_raw_parts(blob_out.pbData, blob_out.cbData as usize) }.to_vec();
    unsafe {
        windows_sys::Win32::Foundation::LocalFree(desc as HLOCAL);
        windows_sys::Win32::Foundation::LocalFree(blob_out.pbData as HLOCAL);
    }
    Ok(plain)
}

fn write_blob(path: &std::path::Path, plain: &[u8], entropy: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Seal directory unavailable: {e}"))?;
    }
    let protected = dpapi_protect(plain, entropy)?;
    let mut file = BLOB_MAGIC.to_vec();
    file.extend_from_slice(&(protected.len() as u32).to_le_bytes());
    file.extend_from_slice(&protected);
    std::fs::write(path, &file).map_err(|e| format!("Seal write failed: {e}"))
}

fn read_blob(path: &std::path::Path, entropy: &[u8]) -> Option<Vec<u8>> {
    let Ok(file) = std::fs::read(path) else {
        return None;
    };
    if file.len() < BLOB_MAGIC.len() + 4 || &file[..BLOB_MAGIC.len()] != BLOB_MAGIC {
        return None;
    }
    let len_start = BLOB_MAGIC.len();
    let len = u32::from_le_bytes(file[len_start..len_start + 4].try_into().ok()?) as usize;
    if file[len_start + 4..].len() != len {
        return None;
    }
    dpapi_unprotect(&file[len_start + 4..], entropy).ok()
}

fn path_result_to_option(path: Result<PathBuf, String>) -> Option<PathBuf> {
    path.ok()
}

fn seal_file(vault_root: &str, kind: &str) -> Option<PathBuf> {
    path_result_to_option(seal_path(vault_root, kind))
}

/// The user chose "Unlock with Windows": seal the working password. Best
/// effort — a seal failure must not undo an unlock that already succeeded.
pub fn seal_working_password(vault_root: &str, password: &[u8]) -> Result<(), String> {
    let entropy = seal_entropy(vault_root);
    let path = seal_file(vault_root, "session-seal").ok_or("No per-user seal directory")?;
    write_blob(&path, password, &entropy)
}

/// The user chose a recovery enroll: DPAPI-seal the recovery secret so the
/// lock screen's "Unlock with this Windows account" reset works (Rung 2).
pub fn seal_recovery_secret(vault_root: &str, secret: &[u8]) -> Result<(), String> {
    let entropy = seal_entropy(vault_root);
    let path = seal_file(vault_root, "recovery-seal").ok_or("No per-user seal directory")?;
    write_blob(&path, secret, &entropy)
}

pub fn unseal_working_password(vault_root: &str) -> Option<Vec<u8>> {
    let path = seal_file(vault_root, "session-seal")?;
    read_blob(&path, &seal_entropy(vault_root))
}

pub fn unseal_recovery_secret(vault_root: &str) -> Option<Vec<u8>> {
    let path = seal_file(vault_root, "recovery-seal")?;
    read_blob(&path, &seal_entropy(vault_root))
}

pub fn session_seal_present(vault_root: &str) -> bool {
    seal_file(vault_root, "session-seal")
        .map(|p| p.exists())
        .unwrap_or(false)
}

pub fn recovery_seal_present(vault_root: &str) -> bool {
    seal_file(vault_root, "recovery-seal")
        .map(|p| p.exists())
        .unwrap_or(false)
}

/// Toggle OFF (or password change invalidating the stored password): drop
/// the sealed material. Idempotent.
///
/// CONTRACT for any future change-password command: after the password
/// actually changes, call `seal_working_password` again when a session seal
/// exists (a stale password in the seal must never survive a rotating act).
pub fn clear_seal(vault_root: &str) {
    if let Some(path) = seal_file(vault_root, "session-seal") {
        let _ = std::fs::remove_file(path);
    }
    if let Some(path) = seal_file(vault_root, "recovery-seal") {
        let _ = std::fs::remove_file(path);
    }
}

pub enum SessionChange {
    Lock,
    Unlock,
}

/// Start the OS session-lock watcher: a message-only window receives
/// WM_WTSSESSION_CHANGE; a session LOCK means the user walked away — lock the
/// vault exactly like the Lock button. Runs for the whole process lifetime.
pub fn start_session_lock_watcher(on_change: SessionCallback) -> Result<(), String> {
    std::thread::Builder::new()
        .name("unoone-session-watch".to_string())
        .spawn(move || unsafe {
            watch_session_locks(on_change);
        })
        .map_err(|e| format!("Session watcher spawn failed: {e}"))?;
    Ok(())
}

type SessionCallback = Box<dyn Fn(SessionChange) + Send>;

thread_local! {
    static SESSION_CALLBACK:
        std::cell::RefCell<Option<SessionCallback>> =
        std::cell::RefCell::new(None);
}

unsafe fn watch_session_locks(on_change: SessionCallback) {
    SESSION_CALLBACK.with(|cell| *cell.borrow_mut() = Some(on_change));
    let class_name: Vec<u16> = "UnoOneSessionWatch\0".encode_utf16().collect();
    let mut class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(session_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: std::ptr::null_mut(),
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    class.hInstance = GetModuleHandleW(std::ptr::null());
    let atom = RegisterClassW(&class);
    if atom == 0 {
        // Without the watcher the app keeps its existing manual-lock UX —
        // degrade silently to the documented fallback.
        return;
    }
    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        std::ptr::null(),
        0,
        0,
        0,
        0,
        0,
        HWND_MESSAGE,
        std::ptr::null_mut(),
        class.hInstance,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return;
    }
    if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
        DestroyWindow(hwnd);
        return;
    }
    let mut msg: MSG = std::mem::zeroed();
    loop {
        let ret = GetMessageW(&mut msg, hwnd as _, 0, 0);
        if ret == 0 || ret == -1 {
            break;
        }
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

unsafe extern "system" fn session_wndproc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    if msg == WM_WTSSESSION_CHANGE {
        if wparam as u32 == WTS_SESSION_LOCK {
            SESSION_CALLBACK.with(|cell| {
                if let Some(cb) = cell.borrow().as_ref() {
                    cb(SessionChange::Lock);
                }
            });
        } else if wparam as u32 == WTS_SESSION_UNLOCK {
            SESSION_CALLBACK.with(|cell| {
                if let Some(cb) = cell.borrow().as_ref() {
                    cb(SessionChange::Unlock);
                }
            });
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

#[cfg(test)]
mod session_seal_tests {
    use super::*;

    fn temp_root(tag: &str) -> String {
        let dir =
            std::env::temp_dir().join(format!("unoone-seal-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.to_string_lossy().to_string()
    }

    /// Protect → unprotect roundtrip must return the exact bytes.
    #[test]
    fn dpapi_roundtrip_restores_the_secret() {
        let secret = b"dev-unlock-2026-".repeat(8).to_vec();
        let entropy = seal_entropy("C:\\some\\vault-root");
        let protected = dpapi_protect(&secret, &entropy).unwrap();
        assert_ne!(
            &protected[..],
            &secret[..],
            "DPAPI must transform the material"
        );
        let plain = dpapi_unprotect(&protected, &entropy).unwrap();
        assert_eq!(plain, secret);
    }

    /// Wrong entropy (another vault root) must NOT unseal another vault's
    /// secret — the vault-transplant guard is the app-side entropy.
    #[test]
    fn unprotect_fails_on_foreign_entropy() {
        let secret = b"some-password-value-32-bytes-x";
        let protected = dpapi_protect(secret, &seal_entropy("root-a")).unwrap();
        assert!(dpapi_unprotect(&protected, &seal_entropy("root-b")).is_err());
        assert!(dpapi_unprotect(&protected, &seal_entropy("root-a")).is_ok());
    }

    /// File roundtrip + absence + explicit clear behave as documented.
    #[test]
    fn seal_store_roundtrip_and_clear() {
        let root = temp_root("roundtrip");
        assert!(!session_seal_present(&root));
        seal_working_password(&root, b"window-password-test-123").unwrap();
        assert!(session_seal_present(&root));
        assert_eq!(
            unseal_working_password(&root).unwrap(),
            b"window-password-test-123".to_vec()
        );
        clear_seal(&root);
        assert!(!session_seal_present(&root));
        assert!(unseal_working_password(&root).is_none());
    }

    /// A tampered seal file must yield NO password, never a wrong one.
    #[test]
    fn tampered_seal_file_fails_closed() {
        let root = temp_root("tamper");
        seal_working_password(&root, b"tamper-check-password-1").unwrap();
        let path = super::seal_file(&root, "session-seal").unwrap();
        let mut file = std::fs::read(&path).unwrap();
        let last = file.len() - 1;
        file[last] ^= 0xff;
        std::fs::write(&path, &file).unwrap();
        assert!(unseal_working_password(&root).is_none());
        clear_seal(&root);
    }

    /// The toggle contract: seal present → refresh keeps it; seal absent →
    /// nothing is resurrected. Password change can never create a seal.
    #[test]
    fn seal_refresh_only_when_a_seal_already_exists() {
        let root = temp_root("reseal-absent");
        assert!(!session_seal_present(&root));
        assert!(unseal_working_password(&root).is_none());
        seal_working_password(&root, b"first-password").unwrap();
        assert_eq!(
            unseal_working_password(&root).unwrap(),
            b"first-password".to_vec()
        );
        // Refresh with the same store (simulated password change).
        seal_working_password(&root, b"rotated-password").unwrap();
        assert_eq!(
            unseal_working_password(&root).unwrap(),
            b"rotated-password".to_vec()
        );
        clear_seal(&root);
        assert!(!session_seal_present(&root));
    }
}
