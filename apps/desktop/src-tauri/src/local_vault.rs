//! Independent local vault lifecycle, using the existing vault-core format/crypto.
//! No model validation is implied by local storage readiness.
use crate::local_install;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use unoone_vault_core::{vault::VaultCreateResult, Vault};

pub static OPERATIONS: Mutex<()> = Mutex::new(());
const MARKER: &str = "local-install.json";

/// Zero Rust-owned secret input buffers on every exit; never Debug/Serialize.
pub struct Secret(pub Vec<u8>);
impl From<String> for Secret {
    fn from(s: String) -> Self {
        Self(s.into_bytes())
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        unoone_vault_core::crypto::secure_zero(&mut self.0);
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    version: u32,
    vault_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    New,
    Locked,
    Interrupted,
}

pub fn inspect(root: &Path, pending: &Path) -> Result<(State, String), String> {
    local_install::checked_path(root)?;
    local_install::checked_path(pending)?;
    match (local_install::present(root), local_install::present(pending)) {
        (true, true) => Err("Both active and interrupted local vaults exist. Nothing was replaced; preserve both for manual recovery.".into()),
        (true, false) => Ok((State::Locked, open(root)?.vault_id().unwrap_or_default().to_owned())),
        (false, true) => { local_install::private_owner(pending)?; Ok((State::Interrupted, String::new())) },
        (false, false) => Ok((State::New, String::new())),
    }
}

pub fn open(root: &Path) -> Result<Vault, String> {
    // Check only the private vault subtree and installation identity, not GBs of
    // future model/runtime assets. They retain their separate verification gate.
    local_install::private_owner(root)?;
    local_install::checked_path(&root.join(MARKER))?;
    let marker = root.join(MARKER);
    let len = fs::metadata(&marker)
        .map_err(|_| "Local vault identity is missing; no automatic re-creation".to_string())?
        .len();
    if len > 4096 {
        return Err("Local vault identity exceeds limit".into());
    }
    let identity: Identity = serde_json::from_slice(&fs::read(marker).map_err(|e| e.to_string())?)
        .map_err(|_| "Malformed local vault identity".to_string())?;
    // v2 is an imported package identity: packaged IDs need not be UUIDs.
    if !match identity.version {
        1 => uuid::Uuid::parse_str(&identity.vault_id).is_ok(),
        2 => valid_package_id(&identity.vault_id),
        _ => false,
    } {
        return Err("Unsupported local vault identity".into());
    }
    local_install::checked_tree(&root.join("VAULT"))?;
    for file in ["header_a.json", "header_b.json"] {
        if let Ok(m) = fs::metadata(root.join("VAULT/header").join(file)) {
            if m.len() > 65536 {
                return Err("Local vault header exceeds limit".into());
            }
        }
    }
    let id_path = root.join("VAULT/identity/vault.id");
    if fs::metadata(&id_path).map_err(|e| e.to_string())?.len() > 128 {
        return Err("Invalid vault ID size".into());
    }
    if fs::read_to_string(id_path)
        .map_err(|e| e.to_string())?
        .trim()
        != identity.vault_id
    {
        return Err("Local vault identities disagree; no automatic migration".into());
    }
    let vault = Vault::open(root).map_err(|e| format!("Cannot open local vault: {e}"))?;
    if vault.vault_id() != Some(identity.vault_id.as_str()) {
        return Err("Header and local identity disagree".into());
    }
    Ok(vault)
}

fn sync_directory(path: &Path) -> Result<(), String> {
    #[cfg(not(unix))]
    let _ = path; // std does not offer portable directory fsync on Windows.
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|f| f.sync_all())
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn publish(root: &Path, pending: &Path) -> Result<(), String> {
    local_install::checked_path(root)?;
    if local_install::present(root) {
        return Err("Refusing to replace an existing local vault".into());
    }
    rename_exclusive(pending, root).map_err(|e| {
        format!("Local vault publication interrupted; preserve pending directory: {e}")
    })?;
    sync_directory(root.parent().ok_or("Missing parent")?)
}

pub fn create(root: &Path, pending: &Path, password: &[u8]) -> Result<VaultCreateResult, String> {
    if password.len() < 8 || password.len() > 4096 {
        return Err("Password must contain 8–4096 UTF-8 bytes".into());
    }
    if inspect(root, pending)?.0 != State::New {
        return Err(
            "A vault or interrupted creation already exists. Use unlock/recovery, not create."
                .into(),
        );
    }
    // Exclusive mkdir claims first creation. A crash retains pending, never
    // silently starts a second identity or deletes the first attempt.
    let parent = root.parent().ok_or("Missing local data parent")?;
    local_install::checked_path(parent)?;
    if !local_install::present(parent) {
        local_install::private_dir(parent)?;
    }
    if local_install::present(pending) {
        return Err("Creation already in progress".into());
    }
    local_install::claim_private_dir(pending)?;
    let created = Vault::create(pending, password)
        .map_err(|e| format!("Creation interrupted; existing files retained: {e}"))?;
    // Protect the vault subtree, also relied upon by open()/backup validation.
    // vault-core created VAULT itself, so apply the same owner-only policy as a
    // claimed directory (0700 on Unix; current-user owner + protected DACL on
    // Windows, where an elevated process otherwise leaves Administrators as owner).
    local_install::restrict_new_subdir(&pending.join("VAULT"))?;
    let marker = Identity {
        version: 1,
        vault_id: created.vault_id.clone(),
    };
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(pending.join(MARKER))
        .map_err(|e| e.to_string())?;
    file.write_all(&serde_json::to_vec(&marker).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())?;
    // Close before staging is sealed: on Windows an open handle on a file under
    // `pending` makes the staging→active publication rename fail ("Access is
    // denied", os error 5) for the whole vault directory.
    drop(file);
    // Validate the identity before publication. Creation already authenticated
    // the header; reopening here is structural, never a fake unlock.
    open(pending)?;
    for path in local_install::checked_tree(pending)? {
        // Durability of the staged identity/headers/journal. On Windows a
        // read-only handle cannot be flushed (sync_all maps to
        // FlushFileBuffers, which requires write access: os error 5), so open
        // with write access there — vault-core does the same for staged
        // records. Same files, same flush intent, no permission weakening.
        // Each handle is dropped before publication (same rename rule above);
        // the temporaries in this expression close immediately.
        fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
    }
    sync_directory(pending)?;
    publish(root, pending)?;
    Ok(created)
}

/// Explicit recovery of a fully-written staging directory; authentication is
/// required. Incomplete/malformed staging stays untouched for manual recovery.
pub fn resume(root: &Path, pending: &Path, password: &[u8]) -> Result<(), String> {
    if inspect(root, pending)?.0 != State::Interrupted {
        return Err("No interrupted creation to resume".into());
    }
    let mut vault = open(pending)?;
    vault
        .unlock(password)
        .map_err(|_| "Could not authenticate interrupted vault".to_string())?;
    vault.lock().map_err(|e| e.to_string())?;
    drop(vault);
    publish(root, pending)
}

/// Encrypted same-device safety copy, never a second active replica. No model
/// files or raw key extraction. Caller must hold OPERATIONS and a locked state.
pub fn backup(root: &Path, destination: &Path) -> Result<(), String> {
    open(root)?;
    if local_install::present(destination) {
        return Err("Backup destination already exists".into());
    }
    copy_vault_subtree(&root.join("VAULT"), destination)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination.join(MARKER))
        .map_err(|e| e.to_string())?;
    f.write_all(&fs::read(root.join(MARKER)).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    open(destination)?;
    write_backup_complete(destination)
}

/// Universal backup (2026-11-05: the package-storage user — the storage kind
/// where physical loss is MOST likely — previously had no encrypted-backup
/// feature at all). Same discipline as `backup`, but the verification is the
/// storage-agnostic vault-core open (no local-install identity marker), and
/// the source VAULT subtree is copied verbatim so a restore stays a plain
/// directory copy back.
pub fn backup_package(root: &Path, destination: &Path) -> Result<(), String> {
    unoone_vault_core::Vault::open(root).map_err(|e| format!("Failed to open vault: {e}"))?;
    if local_install::present(destination) {
        return Err("Backup destination already exists".into());
    }
    copy_vault_subtree(&root.join("VAULT"), destination)?;
    unoone_vault_core::Vault::open(destination)
        .map_err(|e| format!("Backup failed its verification open: {e}"))?;
    write_backup_complete(destination)
}

/// Shared copy discipline: size budget, traversal checks, claimed private
/// destination, create-new sync'd files, empty structural dirs included.
// Compare exact encrypted members, not just the two visible headers. A
// structurally openable copy with missing records is not a completed backup.
fn encrypted_manifest(root: &Path) -> Result<Vec<(std::path::PathBuf, [u8; 32])>, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut members = Vec::new();
    let mut remaining = 2u64 * 1024 * 1024 * 1024;
    for path in local_install::checked_tree(root)? {
        let name = path
            .strip_prefix(root)
            .map_err(|_| "Unexpected backup path")?
            .to_path_buf();
        let mut input = fs::File::open(&path).map_err(|_| "Cannot open backup member")?;
        let mut h = Sha256::new();
        let mut buf = [0u8; 32768];
        loop {
            let n = input.read(&mut buf).map_err(|_| "Backup read failed")?;
            if n == 0 {
                break;
            }
            remaining = remaining
                .checked_sub(n as u64)
                .ok_or("Backup exceeds 2 GiB")?;
            h.update(&buf[..n]);
        }
        members.push((name, h.finalize().into()));
    }
    members.sort();
    Ok(members)
}

/// Authenticate only an exclusively created disposable restore, never the
/// original or backup. Never publish it as the active writable replica.
pub fn rehearse_backup(source: &Path, password: &[u8]) -> Result<usize, String> {
    if !(8..=4096).contains(&password.len()) {
        return Err("Enter the original Vault password".into());
    }
    local_install::private_owner(source)?;
    local_install::checked_path(&source.join("BACKUP_COMPLETE"))?;
    if !source.join("BACKUP_COMPLETE").is_file() {
        return Err("Backup is not complete".into());
    }
    let parent = source.parent().ok_or("Missing backup folder")?;
    let scratch = parent.join(format!(".rehearsal-{}", uuid::Uuid::new_v4()));
    // Claim a private parent first. Cleanup below can only target our own tree.
    local_install::claim_private_dir(&scratch)?;
    let result = (|| -> Result<usize, String> {
        let staged = scratch.join("verification");
        copy_vault_subtree(&source.join("VAULT"), &staged)?;
        check_journal(&staged)?;
        verify_payload(&staged, password)
    })();
    fs::remove_dir_all(&scratch)
        .map_err(|_| "The encrypted test copy could not be removed. Keep backups private.")?;
    result
}

fn verify_payload(staged: &Path, password: &[u8]) -> Result<usize, String> {
    let mut vault = Vault::open(staged).map_err(|_| "Restored header is unreadable")?;
    vault
        .unlock(password)
        .map_err(|_| "Password or encrypted header did not verify")?;
    let mut count = 0usize;
    let records = staged.join("VAULT/records");
    let mut seen = std::collections::BTreeSet::new();
    for entry in fs::read_dir(&records).map_err(|_| "Cannot enumerate records")? {
        let entry = entry.map_err(|_| "Cannot read record entry")?;
        if !entry
            .file_type()
            .map_err(|_| "Record type unavailable")?
            .is_file()
        {
            return Err("Unexpected record directory or link".into());
        }
        let p = entry.path();
        local_install::checked_path(&p)?;
        let id = p
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|s| s.strip_suffix(".enc.json"))
            .ok_or("Unexpected record member")?;
        if !seen.insert(id.to_ascii_lowercase()) || p != records.join(format!("{id}.enc.json")) {
            return Err("Duplicate or ambiguous record path".into());
        }
        if fs::metadata(&p).map_err(|_| "Record unavailable")?.len() > 32 * 1024 * 1024 {
            return Err("Record exceeds verification bound".into());
        }
        vault.verify_stored_record(id).map_err(|_| {
            "Record authentication failed or legacy metadata requires separate review"
        })?;
        count += 1;
    }
    vault
        .lock()
        .map_err(|_| "Restored Vault could not be locked")?;
    Ok(count)
}

fn copy_vault_subtree(source_vault: &Path, destination: &Path) -> Result<(), String> {
    if total_vault_bytes(source_vault)? > 2 * 1024 * 1024 * 1024 {
        return Err("Backup exceeds 2 GiB safety limit; use an offline filesystem backup".into());
    }
    let original = encrypted_manifest(source_vault)?;
    local_install::claim_private_dir(destination)?;
    // Include empty structural directories: vault-core needs them after restore.
    fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
        local_install::private_dir(to)?;
        for e in fs::read_dir(from).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let dest = to.join(e.file_name());
            if e.file_type().map_err(|e| e.to_string())?.is_dir() {
                copy_dir(&e.path(), &dest)?;
            } else {
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(dest)
                    .map_err(|e| e.to_string())?;
                let mut input = fs::File::open(e.path()).map_err(|e| e.to_string())?;
                std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
                output.sync_all().map_err(|e| e.to_string())?;
            }
        }
        sync_directory(to)
    }
    let copied = destination.join("VAULT");
    copy_dir(source_vault, &copied)?;
    if original != encrypted_manifest(&copied)? || original != encrypted_manifest(source_vault)? {
        return Err(
            "Backup membership or contents changed during copying. No completion marker written."
                .into(),
        );
    }
    Ok(())
}

fn total_vault_bytes(source_vault: &Path) -> Result<u64, String> {
    let files = local_install::checked_tree(source_vault)?;
    files.iter().try_fold(0u64, |sum, f| {
        sum.checked_add(fs::metadata(f).map_err(|e| e.to_string())?.len())
            .ok_or_else(|| "Backup too large".to_string())
    })
}

fn write_backup_complete(destination: &Path) -> Result<(), String> {
    let mut complete = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination.join("BACKUP_COMPLETE"))
        .map_err(|e| e.to_string())?;
    complete
        .write_all(
            b"Encrypted backup only; never activate as a second writable replica.
",
        )
        .map_err(|e| e.to_string())?;
    complete.sync_all().map_err(|e| e.to_string())?;
    sync_directory(destination)
}

// Never let a racing mkdir turn publication into a replacement (even of an
// empty directory). Both paths are on the same app-data volume.
fn rename_exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use std::ffi::{c_char, CString};
        use std::os::unix::ffi::OsStrExt;
        let a = CString::new(from.as_os_str().as_bytes())?;
        let b = CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both CStrings stay live; AT_FDCWD and RENAME_NOREPLACE
        // on Linux, RENAME_EXCL on Darwin. Unsupported FS fails closed.
        #[cfg(target_os = "linux")]
        let rc = unsafe {
            unsafe extern "C" {
                fn renameat2(
                    fd: i32,
                    a: *const c_char,
                    fd2: i32,
                    b: *const c_char,
                    flags: u32,
                ) -> i32;
            }
            renameat2(-100, a.as_ptr(), -100, b.as_ptr(), 1)
        };
        #[cfg(target_os = "macos")]
        let rc = unsafe {
            unsafe extern "C" {
                fn renamex_np(a: *const c_char, b: *const c_char, flags: u32) -> i32;
            }
            renamex_np(a.as_ptr(), b.as_ptr(), 4)
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
        let wide = |p: &Path| {
            p.as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect::<Vec<_>>()
        };
        let (a, b) = (wide(from), wide(to));
        // SAFETY: OS-derived paths, NUL terminated for the duration of call.
        if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_WRITE_THROUGH) } != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    Err(std::io::ErrorKind::Unsupported.into())
}

const SEAL: &str = "RESTORE_V1.mac";
fn valid_package_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| "Cannot claim recovery file")?;
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|_| "Cannot flush recovery file".into())
}
fn small(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    local_install::checked_path(path)?;
    let mut buf = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut buf))
        .map_err(|_| "Missing required backup file")?;
    if buf.is_empty() || buf.len() as u64 > max {
        return Err("Invalid backup member size".into());
    }
    Ok(buf)
}
// Never let journal recovery construct paths from an unvalidated transaction.
fn check_journal(root: &Path) -> Result<(), String> {
    use unoone_vault_core::journal::{JournalEntry, JournalState};
    let dir = root.join("VAULT/journal");
    for e in fs::read_dir(&dir).map_err(|_| "Missing journal")? {
        let p = e.map_err(|_| "Unreadable journal")?.path();
        let tx: JournalEntry =
            serde_json::from_slice(&small(&p, 65536)?).map_err(|_| "Malformed transaction")?;
        let id = uuid::Uuid::parse_str(&tx.transaction_id).map_err(|_| "Invalid transaction ID")?;
        let suffix = match tx.state {
            JournalState::Committed => "committed",
            JournalState::RolledBack => "rolled_back",
            JournalState::Pending => {
                return Err("Unfinished journal; recover the original first".into())
            }
        };
        if id.to_string() != tx.transaction_id || p != dir.join(format!("tx-{id}-{suffix}.json")) {
            return Err("Unexpected journal member".into());
        }
    }
    Ok(())
}

// A testable copy becomes restorable only when the native backup operation
// seals it. A bare completion marker cannot detect removal of a whole record.
// Include all directory names (even empty), path boundaries and file contents.
fn fingerprint(folder: &Path) -> Result<[u8; 32], String> {
    use sha2::{Digest, Sha256};
    fn dirs(
        dir: &Path,
        entries: &mut Vec<(std::path::PathBuf, Option<[u8; 32]>)>,
    ) -> Result<(), String> {
        for e in fs::read_dir(dir).map_err(|_| "Cannot inspect backup directory")? {
            let e = e.map_err(|_| "Cannot inspect backup entry")?;
            if e.file_type().map_err(|_| "Unknown backup entry")?.is_dir() {
                entries.push((e.path(), None));
                dirs(&e.path(), entries)?;
            }
        }
        Ok(())
    }
    let mut entries = encrypted_manifest(folder)?
        .into_iter()
        .filter(|(p, _)| p != Path::new(SEAL))
        .map(|(p, h)| (folder.join(p), Some(h)))
        .collect::<Vec<_>>();
    dirs(folder, &mut entries)?;
    let mut rows = Vec::new();
    for (p, h) in entries {
        let rel = p.strip_prefix(folder).map_err(|_| "Invalid backup path")?;
        let mut name = String::new();
        for c in rel.iter() {
            let s = c.to_str().ok_or("Nonportable backup filename")?;
            if s.contains(['\\', ':']) || s.ends_with([' ', '.']) {
                return Err("Ambiguous backup filename".into());
            }
            name.push('/');
            name.push_str(s);
        }
        rows.push((name, h));
    }
    rows.sort();
    let mut digest = Sha256::new();
    digest.update(b"UnoOne/W02/1\0");
    for (name, h) in rows {
        digest.update(name.as_bytes());
        digest.update([0, h.is_some() as u8]);
        if let Some(hash) = h {
            digest.update(hash)
        }
    }
    Ok(digest.finalize().into())
}
fn backup_tag(folder: &Path, password: &[u8], digest: &[u8; 32]) -> Result<[u8; 32], String> {
    use unoone_vault_core::crypto::{derive_domain_key, hmac_sha256, secure_zero};
    if !(8..=4096).contains(&password.len()) {
        return Err("Enter the original backup password".into());
    }
    let id = String::from_utf8(small(&folder.join("VAULT/identity/vault.id"), 128)?)
        .map_err(|_| "Invalid identity")?;
    if !valid_package_id(id.trim()) {
        return Err("Unsupported backup identity".into());
    }
    for slot in ["header_a.json", "header_b.json"] {
        let p = folder.join("VAULT/header").join(slot);
        if local_install::present(&p) {
            let header: unoone_vault_core::header::VaultHeader =
                serde_json::from_slice(&small(&p, 65536)?)
                    .map_err(|_| "Malformed backup header")?;
            if header.vault_id != id.trim() || !header.is_committed() {
                return Err("Inconsistent backup header".into());
            }
        }
    }
    let vault = if local_install::present(&folder.join(MARKER)) {
        open(folder)?
    } else {
        Vault::open(folder).map_err(|_| "Missing backup header")?
    };
    // Header-only: full unlock performs journal writes. Never run full
    // unlock on the source folder.
    let mut master = vault
        .header()
        .ok_or("Missing header")?
        .unlock_with_password(password)
        .map_err(|_| "Password or backup header did not verify")?;
    let mut key = derive_domain_key(&master, "unoone-backup/restore/v1");
    secure_zero(&mut master);
    let tag = hmac_sha256(&key, digest);
    secure_zero(&mut key);
    Ok(tag)
}

pub fn seal_tested_backup(folder: &Path, password: &[u8]) -> Result<usize, String> {
    // Only the native post-copy backup path calls this. Never expose a
    // command that can bless an arbitrary existing folder as a new backup.
    let digest = fingerprint(folder)?;
    let tag = backup_tag(folder, password, &digest)?;
    let count = rehearse_backup(folder, password)?;
    if fingerprint(folder)? != digest {
        return Err("Backup changed during verification".into());
    }
    write_new(&folder.join(SEAL), &tag)?;
    sync_directory(folder)?;
    sync_directory(folder.parent().ok_or("Missing backup parent")?)?;
    Ok(count)
}

/// Destination is always OS-derived. Interrupted random staging directories
/// are never detected as local-install.pending, resumed, or trusted on restart.
pub fn restore_new(
    root: &Path,
    pending: &Path,
    source: &Path,
    password: &[u8],
) -> Result<usize, String> {
    if inspect(root, pending)?.0 != State::New {
        return Err(
            "Restore requires a new installation without an existing or interrupted vault".into(),
        );
    }
    let parent = root.parent().ok_or("Missing local storage parent")?;
    if parent.starts_with(source) || !(8..=4096).contains(&password.len()) {
        return Err("Select a separate backup folder and enter its password".into());
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(source.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        {
            return Err("Use a local drive folder, not a network or device path".into());
        }
    }
    local_install::checked_tree(source)?;
    let tag = small(&source.join(SEAL), 32).map_err(|_| {
        "Select a backup made with Back up and test password; unsealed copies cannot be restored"
    })?;
    let digest = fingerprint(source)?;
    // Authenticate every member before allocating any scratch data. The
    // staged tree must match this exact digest before journal recovery runs.
    let expected = backup_tag(source, password, &digest)?;
    if tag.len() != 32 || expected.iter().zip(&tag).fold(0u8, |v, (a, b)| v | (a ^ b)) != 0 {
        return Err("Backup authentication failed; preserve the original".into());
    }
    if !local_install::present(parent) {
        local_install::private_dir(parent)?;
    }
    let scratch = parent.join(format!(".restore-{}", uuid::Uuid::new_v4()));
    local_install::claim_private_dir(&scratch)?;
    let staged = scratch.join("candidate");
    let result = (|| {
        copy_vault_subtree(&source.join("VAULT"), &staged)?;
        let complete = small(&source.join("BACKUP_COMPLETE"), 128)?;
        if complete != b"Encrypted backup only; never activate as a second writable replica.\n" {
            return Err("Incomplete backup".into());
        }
        write_new(&staged.join("BACKUP_COMPLETE"), &complete)?;
        if local_install::present(&source.join(MARKER)) {
            write_new(&staged.join(MARKER), &small(&source.join(MARKER), 4096)?)?;
        }
        if digest != fingerprint(&staged)? {
            return Err("Unexpected or missing backup members".into());
        }
        fs::remove_file(staged.join("BACKUP_COMPLETE"))
            .map_err(|_| "Cannot prepare restored copy")?;
        if !local_install::present(&staged.join(MARKER)) {
            let id = Vault::open(&staged)
                .map_err(|_| "Cannot open package copy")?
                .vault_id()
                .ok_or("Missing identity")?
                .to_owned();
            let marker = serde_json::to_vec(&Identity {
                version: 2,
                vault_id: id,
            })
            .map_err(|_| "Cannot encode identity")?;
            write_new(&staged.join(MARKER), &marker)?;
        }
        open(&staged)?;
        check_journal(&staged)?;
        let count = verify_payload(&staged, password)?;
        open(&staged)?;
        if digest != fingerprint(source)? || small(&source.join(SEAL), 32)? != tag {
            return Err("Backup changed during restore".into());
        }
        for f in local_install::checked_tree(&staged)? {
            OpenOptions::new()
                .write(true)
                .open(f)
                .and_then(|f| f.sync_all())
                .map_err(|_| "Cannot flush restored file")?;
        }
        for dir in ["VAULT/journal", "VAULT/locks", "VAULT", ""] {
            sync_directory(&staged.join(dir))?;
        }
        sync_directory(&scratch)?;
        if inspect(root, pending)?.0 != State::New {
            return Err("Local installation changed; restore stopped".into());
        }
        publish(root, &staged)?;
        Ok(count)
    })();
    // Only a scratch directory claimed by this invocation. Never delete a
    // previous attempt, the backup, the active installation or setup staging.
    let _ = fs::remove_dir_all(&scratch);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use unoone_vault_core::{Record, RecordType};
    fn fixture() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
        let dir = tempfile::tempdir_in(local_install::test_temp_root()).unwrap();
        let (root, pending) = local_install::roots(dir.path()).unwrap();
        (dir, root, pending)
    }
    #[test]
    fn independent_crypto_wrong_key_recovery_and_encrypted_backup() {
        let (dir, root, pending) = fixture();
        assert_eq!(inspect(&root, &pending).unwrap().0, State::New);
        let created = create(&root, &pending, b"password-one").unwrap();
        let (other_dir, other, other_pending) = fixture();
        let other_created = create(&other, &other_pending, b"password-one").unwrap();
        assert_ne!(created.vault_id, other_created.vault_id);
        let mut a = open(&root).unwrap();
        let mut b = open(&other).unwrap();
        assert!(a.unlock(b"wrong-password").is_err());
        assert!(!a.is_unlocked());
        a.unlock(b"password-one").unwrap();
        b.unlock(b"password-one").unwrap();
        assert_ne!(a.master_key(), b.master_key());
        let record = Record::new(RecordType::Memory, "DESKTOP", "local-test");
        a.write_record(record.clone(), b"private local record")
            .unwrap();
        a.lock().unwrap();
        let mut recovered = open(&root).unwrap();
        recovered
            .unlock_with_recovery(&created.recovery_phrase)
            .unwrap();
        assert_eq!(
            recovered.read_record(&record.record_id).unwrap().1,
            b"private local record"
        );
        let retired = Record::new(RecordType::Memory, "DESKTOP", "retire-test");
        recovered
            .write_record(retired.clone(), b"temporary")
            .unwrap();
        recovered
            .delete_record(&retired.record_id, "DESKTOP", "retire-test")
            .unwrap();
        assert!(recovered.read_record(&retired.record_id).is_err());
        recovered.verify_stored_record(&retired.record_id).unwrap();
        recovered.lock().unwrap();
        let copy = dir.path().join("backup");
        backup(&root, &copy).unwrap();
        assert!(copy.join("BACKUP_COMPLETE").is_file());
        let original = encrypted_manifest(&copy.join("VAULT")).unwrap();
        assert!(rehearse_backup(&copy, b"wrong-password").is_err());
        assert_eq!(rehearse_backup(&copy, b"password-one").unwrap(), 2);
        assert_eq!(original, encrypted_manifest(&copy.join("VAULT")).unwrap());
        let mut restored = open(&copy).unwrap();
        restored.unlock(b"password-one").unwrap();
        assert_eq!(
            restored.read_record(&record.record_id).unwrap().1,
            b"private local record"
        );
        assert!(backup(&root, &copy).is_err());
        let nested = copy.join("VAULT/records/extra");
        fs::create_dir(&nested).unwrap();
        fs::write(
            nested.join(format!("{}.enc.json", record.record_id)),
            b"damaged",
        )
        .unwrap();
        assert!(rehearse_backup(&copy, b"password-one").is_err());
        assert!(create(&root, &pending, b"another-password").is_err());

        assert_eq!(
            open(&root).unwrap().vault_id(),
            Some(created.vault_id.as_str())
        );
        for file in local_install::checked_tree(&root).unwrap() {
            let bytes = fs::read(file).unwrap();
            assert!(!bytes
                .windows(b"private local record".len())
                .any(|w| w == b"private local record"));
            assert!(!bytes
                .windows(b"password-one".len())
                .any(|w| w == b"password-one"));
        }
        drop(other_dir);
    }

    #[test]
    fn universal_backup_package_verifies_through_vault_core_open() {
        // 2026-11-05 universality: package-storage backups run the SAME copy
        // discipline but verify via the storage-agnostic vault-core open (no
        // local-install identity marker on the destination). A local vault is a
        // valid fixture for that generic open path.
        let (dir, root, pending) = fixture();
        let created = create(&root, &pending, b"password-one").unwrap();
        let mut a = open(&root).unwrap();
        a.unlock(b"password-one").unwrap();
        let record = Record::new(RecordType::Memory, "DESKTOP", "pkg-bak");
        a.write_record(record.clone(), b"private package record")
            .unwrap();
        a.lock().unwrap();
        drop(a);
        let copy = dir.path().join("pkg-backup");
        backup_package(&root, &copy).unwrap();
        assert!(copy.join("BACKUP_COMPLETE").is_file());
        assert!(
            !copy.join("local-install.json").exists(),
            "no local marker on a package-flavored backup"
        );
        let mut restored = unoone_vault_core::Vault::open(&copy).unwrap();
        restored.unlock(b"password-one").unwrap();
        assert_eq!(
            restored.read_record(&record.record_id).unwrap().1,
            b"private package record"
        );
        // The recovery phrase survives the backup round-trip too.
        let mut again = unoone_vault_core::Vault::open(&copy).unwrap();
        again
            .unlock_with_recovery(&created.recovery_phrase)
            .unwrap();
        assert!(backup_package(&root, &copy).is_err(), "no second replica");
    }
    #[test]
    fn interrupted_create_requires_authentication_and_never_overwrites() {
        let (_dir, root, pending) = fixture();
        create(&root, &pending, b"original-password").unwrap();
        fs::rename(&root, &pending).unwrap();
        assert_eq!(inspect(&root, &pending).unwrap().0, State::Interrupted);
        assert!(create(&root, &pending, b"new-password").is_err());
        assert!(resume(&root, &pending, b"wrong-password").is_err());
        assert!(!root.exists());
        assert!(pending.exists());
        resume(&root, &pending, b"original-password").unwrap();
        assert_eq!(inspect(&root, &pending).unwrap().0, State::Locked);
        local_install::private_dir(&pending).unwrap();
        assert!(inspect(&root, &pending).is_err());
    }
    #[test]
    fn malformed_partial_and_identity_mismatch_fail_closed() {
        let (_dir, root, pending) = fixture();
        local_install::private_dir(&pending).unwrap();
        fs::write(pending.join("evidence"), b"preserve").unwrap();
        assert!(resume(&root, &pending, b"password").is_err());
        assert!(create(&root, &pending, b"password").is_err());
        assert_eq!(fs::read(pending.join("evidence")).unwrap(), b"preserve");
        let (_second, root, pending) = fixture();
        let created = create(&root, &pending, b"original-password").unwrap();
        let marker = fs::read(root.join(MARKER)).unwrap();
        fs::write(root.join(MARKER), b"{}").unwrap();
        assert!(inspect(&root, &pending).is_err());
        assert!(create(&root, &pending, b"replacement-password").is_err());
        fs::write(root.join(MARKER), &marker).unwrap();
        fs::write(
            root.join("VAULT/identity/vault.id"),
            uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
        assert!(open(&root).is_err());
        fs::write(root.join("VAULT/identity/vault.id"), &created.vault_id).unwrap();
        fs::write(root.join("VAULT/header/header_a.json"), b"malformed header").unwrap();
        assert!(open(&root).is_err());
        assert!(create(&root, &pending, b"replacement-password").is_err());
        assert_eq!(
            fs::read(root.join("VAULT/header/header_a.json")).unwrap(),
            b"malformed header"
        );
    }
    #[test]
    fn controlled_restore_local_rejects_damage_preserves_source_and_reopens_locked() {
        let (source_dir, root, pending) = fixture();
        let pw = b"synthetic-password";
        let created = create(&root, &pending, pw).unwrap();
        let mut live = open(&root).unwrap();
        live.unlock(pw).unwrap();
        let rec = Record::new(RecordType::Memory, "DESKTOP", "restore-test");
        live.write_record(rec.clone(), b"synthetic content")
            .unwrap();
        let deleted = Record::new(RecordType::Memory, "DESKTOP", "retired");
        live.write_record(deleted.clone(), b"synthetic deleted")
            .unwrap();
        live.delete_record(&deleted.record_id, "DESKTOP", "retired")
            .unwrap();
        live.lock().unwrap();
        drop(live);
        let baseline = encrypted_manifest(&root).unwrap();
        let backup_dir = source_dir.path().join("backup");
        backup(&root, &backup_dir).unwrap();
        let (new_dir, dest, staging) = fixture();
        let restore = |password: &[u8]| restore_new(&dest, &staging, &backup_dir, password);
        assert!(restore(pw).is_err()); // unsealed legacy copy
        assert_eq!(seal_tested_backup(&backup_dir, pw).unwrap(), 2);
        let backup_before = encrypted_manifest(&backup_dir).unwrap();
        assert!(restore(b"synthetic-wrong").is_err());
        let record = backup_dir.join(format!("VAULT/records/{}.enc.json", rec.record_id));
        let bytes = fs::read(&record).unwrap();
        fs::remove_file(&record).unwrap();
        assert!(restore(pw).is_err()); // deletion cannot pass by reducing the record count
        fs::write(&record, &bytes).unwrap();
        let extra = backup_dir.join("VAULT/attachments/unexpected");
        fs::write(&extra, b"synthetic").unwrap();
        assert!(restore(pw).is_err());
        fs::remove_file(extra).unwrap();
        assert!(!dest.exists() && !staging.exists());
        let orphan = new_dir.path().join(".restore-abandoned");
        local_install::claim_private_dir(&orphan).unwrap();
        fs::write(orphan.join("evidence"), b"unpublished").unwrap();
        assert_eq!(inspect(&dest, &staging).unwrap().0, State::New);
        assert_eq!(restore(pw).unwrap(), 2);
        assert_eq!(
            inspect(&dest, &staging).unwrap(),
            (State::Locked, created.vault_id)
        );
        assert!(!dest.join(SEAL).exists() && !dest.join("BACKUP_COMPLETE").exists());
        assert_eq!(fs::read(orphan.join("evidence")).unwrap(), b"unpublished");
        let published = encrypted_manifest(&dest).unwrap();
        assert!(restore(pw).is_err());
        assert_eq!(encrypted_manifest(&dest).unwrap(), published);
        let mut reopened = open(&dest).unwrap();
        assert!(!reopened.is_unlocked());
        reopened.unlock(pw).unwrap();
        assert_eq!(
            reopened.read_record(&rec.record_id).unwrap().1,
            b"synthetic content"
        );
        assert!(reopened.read_record(&deleted.record_id).is_err());
        reopened.verify_stored_record(&deleted.record_id).unwrap();
        assert_eq!(encrypted_manifest(&root).unwrap(), baseline);
        assert_eq!(encrypted_manifest(&backup_dir).unwrap(), backup_before);
    }

    #[test]
    fn controlled_restore_package_preserves_non_uuid_and_recovery_phrase() {
        let (dir, source, _) = fixture();
        let pw = b"synthetic-password";
        local_install::claim_private_dir(&source).unwrap();
        let created = Vault::create_with_vault_id(&source, pw, "test-package-42").unwrap();
        local_install::restrict_new_subdir(&source.join("VAULT")).unwrap();
        let backup = dir.path().join("package-copy");
        backup_package(&source, &backup).unwrap();
        seal_tested_backup(&backup, pw).unwrap();
        let (_dir, dest, pending) = fixture();
        assert_eq!(restore_new(&dest, &pending, &backup, pw).unwrap(), 0);
        assert_eq!(
            inspect(&dest, &pending).unwrap(),
            (State::Locked, "test-package-42".into())
        );
        open(&dest)
            .unwrap()
            .unlock_with_recovery(&created.recovery_phrase)
            .unwrap();
        assert!(!backup.join(MARKER).exists());
    }
    #[test]
    fn interrupted_setup_and_even_empty_live_directories_are_never_replaced() {
        let (dir, root, pending) = fixture();
        local_install::claim_private_dir(&pending).unwrap();
        fs::write(pending.join("evidence"), b"preserve").unwrap();
        assert!(restore_new(
            &root,
            &pending,
            &dir.path().join("missing"),
            b"synthetic-password"
        )
        .unwrap_err()
        .contains("new installation"));
        local_install::claim_private_dir(&root).unwrap();
        assert!(rename_exclusive(&pending, &root).is_err());
        assert_eq!(fs::read(pending.join("evidence")).unwrap(), b"preserve");
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }
}
