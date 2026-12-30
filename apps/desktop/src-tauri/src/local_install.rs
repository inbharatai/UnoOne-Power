//! Production local storage policy. No Tauri, media discovery or model authority.
//! Paths are supplied by Tauri's OS app-local-data resolver, never by the webview.
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const ROOT_NAME: &str = "local-install";
pub const PENDING_NAME: &str = "local-install.pending";

pub fn present(path: &Path) -> bool {
    // includes dangling symlinks (exists() would incorrectly call those absent).
    fs::symlink_metadata(path).is_ok()
}

/// Reject traversal, symlinks and Windows reparse points at every existing
/// ancestor. Missing suffixes are permitted for first creation, never fabricated.
///
/// Windows paths from `canonicalize()` carry a verbatim (`\\?\`) prefix. While
/// walking components, the prefix pushed ALONE (`\\?\C:`) is a drive-relative
/// form the filesystem cannot inspect (`ERROR_INVALID_FUNCTION`, os error 1)
/// and which carries no path security meaning — the drive root itself is
/// checked the moment the RootDir component is appended. The walk therefore
/// skips metadata queries only while `current` holds just a prefix, so every
/// real component keeps its check.
pub fn checked_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("Local storage requires an absolute path without traversal".into());
    }
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component);
        // A bare Windows drive/UNC prefix alone (e.g. `\\?\C:` or `C:` after a
        // verbatim normalize) is not an inspectable location — the filesystem
        // answers ERROR_INVALID_FUNCTION for it — so skip the query. A verbatim
        // prefix reports is_absolute() even without a root separator, so the
        // discriminator is component shape, not absoluteness: exactly one
        // Prefix component and nothing after it. The drive root itself keeps
        // its check the moment RootDir lands below.
        let prefix_only = matches!(current.components().next(), Some(Component::Prefix(_)))
            && current.components().count() == 1;
        if prefix_only {
            continue;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) => reject_link(&meta)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Cannot inspect local storage: {e}")),
        }
    }
    Ok(())
}

fn reject_link(meta: &fs::Metadata) -> Result<(), String> {
    if meta.file_type().is_symlink() {
        return Err("Local storage cannot contain symbolic links".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Local storage cannot contain junctions or reparse points".into());
        }
    }
    Ok(())
}

pub fn roots(app_data: &Path) -> Result<(PathBuf, PathBuf), String> {
    checked_path(app_data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        let anchor = app_data
            .ancestors()
            .find(|p| present(p))
            .ok_or("Missing app-data ancestor")?;
        let meta = fs::metadata(anchor).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.uid() != unsafe { geteuid() } || meta.mode() & 0o022 != 0 {
            return Err(
                "App-data parent must be owned by this user and not writable by other users".into(),
            );
        }
    }
    let root = app_data.join(ROOT_NAME);
    let pending = app_data.join(PENDING_NAME);
    checked_path(&root)?;
    checked_path(&pending)?;
    Ok((root, pending))
}

/// Create only missing directories; never chmod, delete or replace an existing
/// directory. An unsafe pre-existing local root is a repair-required error.
pub fn private_dir(path: &Path) -> Result<(), String> {
    checked_path(path)?;
    if present(path) {
        return private_owner(path);
    }
    let parent = path.parent().ok_or("Missing local storage parent")?;
    if !present(parent) {
        private_dir(parent)?;
    }
    claim_private_dir(path)
}

/// Exclusive mkdir: even a concurrent first-creation attempt cannot reuse it.
/// The caller must prepare its parent first. Failure leaves all files intact.
pub fn claim_private_dir(path: &Path) -> Result<(), String> {
    checked_path(path)?;
    #[allow(unused_mut)] // mode() is Unix-only
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .map_err(|e| format!("Cannot create private directory: {e}"))?;
    #[cfg(windows)]
    windows_acl(path, true)?;
    private_owner(path)
}

/// Apply the owner-only policy to a directory this process has just created
/// through another component (e.g. vault-core's VAULT directory), then verify it.
/// Never used on pre-existing user directories: those are verified, not changed.
pub fn restrict_new_subdir(path: &Path) -> Result<(), String> {
    checked_path(path)?;
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Err("Local storage root is not a directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    }
    #[cfg(windows)]
    windows_acl(path, true)?;
    private_owner(path)
}

pub fn private_owner(path: &Path) -> Result<(), String> {
    checked_path(path)?;
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_dir() {
        return Err("Local storage root is not a directory".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        if meta.uid() != unsafe { geteuid() } || meta.mode() & 0o077 != 0 {
            return Err(
                "Local storage must be owned by this user with owner-only permissions (0700)"
                    .into(),
            );
        }
    }
    #[cfg(windows)]
    windows_acl(path, false)?;
    Ok(())
}

#[cfg(windows)]
const WINDOWS_ACL_SCRIPT: &str = r#"$ErrorActionPreference='Stop'; $p=$env:UNOONE_PRIVATE_DIRECTORY; $sid=[System.Security.Principal.WindowsIdentity]::GetCurrent().User; if($env:UNOONE_CREATE_ACL -eq '1'){ $acl=[System.IO.Directory]::GetAccessControl($p); if($acl.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $sid.Value){throw 'owner mismatch'}; $acl.SetAccessRuleProtection($true,$false); foreach($existing in @($acl.Access)){ $acl.RemoveAccessRuleSpecific($existing) }; $rule=New-Object System.Security.AccessControl.FileSystemAccessRule($sid,'FullControl','ContainerInherit,ObjectInherit','None','Allow'); $acl.AddAccessRule($rule); [System.IO.Directory]::SetAccessControl($p,$acl) }; $a=[System.IO.Directory]::GetAccessControl($p); if($a.GetOwner([System.Security.Principal.SecurityIdentifier]).Value -ne $sid.Value){throw 'owner mismatch'}; if(!$a.AreAccessRulesProtected){throw 'inherited access remains'}; $ok=$false; foreach($r in $a.GetAccessRules($true,$true,[System.Security.Principal.SecurityIdentifier])){ if($r.AccessControlType -eq 'Allow'){if($r.IdentityReference.Value -ne $sid.Value){throw 'non-owner access'}; if($r.FileSystemRights -ne [System.Security.AccessControl.FileSystemRights]::FullControl){throw 'owner permission mismatch'}; $ok=$true} }; if(!$ok){throw 'missing owner access'}"#;

#[cfg(windows)]
/// Windows PowerShell 5.1 by absolute path (no PATH lookup), with an inherited
/// PowerShell 7 `PSModulePath` removed: 5.1 otherwise tries to load pwsh 7's
/// Microsoft.PowerShell.Security module and fails before any ACL is checked.
/// The script itself uses .NET Framework ACL APIs, so no module is required.
fn windows_powershell() -> std::process::Command {
    let exe = std::env::var_os("SystemRoot")
        .map(|root| {
            PathBuf::from(root)
                .join("System32")
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")
        })
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell.exe"));
    let mut command = std::process::Command::new(exe);
    crate::console_child::hide_console(&mut command);
    command.env_remove("PSModulePath");
    command
}

#[cfg(windows)]
fn windows_acl(path: &Path, create: bool) -> Result<(), String> {
    // Fixed script; path passed as environment data, never interpolated as code.
    // Use the current SID, not a localized username. Fail closed if ACL setup or
    // verification is unavailable. Must be physically qualified on Windows.
    let script = WINDOWS_ACL_SCRIPT;
    let status = windows_powershell()
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("UNOONE_PRIVATE_DIRECTORY", path)
        .env("UNOONE_CREATE_ACL", if create { "1" } else { "0" })
        .output()
        .map_err(|_| "Cannot verify private local storage ACL".to_string())?;
    if !status.status.success() {
        // Surface the PowerShell failure itself (script error text, no secrets in
        // it) so a rejected ACL shows its real cause instead of a blanket string.
        let detail = format!(
            "{}\n{}",
            String::from_utf8_lossy(&status.stderr),
            String::from_utf8_lossy(&status.stdout)
        );
        let first_line: String = detail
            .lines()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim().chars().take(160).collect())
            .unwrap_or_default();
        if first_line.is_empty() {
            return Err("Private local storage ACL validation failed".into());
        }
        return Err(format!(
            "Private local storage ACL validation failed: {first_line}"
        ));
    }
    Ok(())
}

/// Bounded metadata walk: rejects links, reparse points, devices, hard links,
/// and path escapes before opening vault-core or copying an encrypted backup.
pub fn checked_tree(root: &Path) -> Result<Vec<PathBuf>, String> {
    private_owner(root)?;
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    let mut files = Vec::new();
    let mut count = 0;
    while let Some((dir, depth)) = pending.pop() {
        if depth > 32 {
            return Err("Local vault directory depth exceeds limit".into());
        }
        for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let path = entry.map_err(|e| e.to_string())?.path();
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            reject_link(&meta)?;
            count += 1;
            if count > 100_000 {
                return Err("Local vault entry limit exceeded".into());
            }
            if meta.is_dir() {
                pending.push((path, depth + 1));
            } else if meta.is_file() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if meta.nlink() != 1 {
                        return Err("Hard-linked local vault files are not allowed".into());
                    }
                }
                #[cfg(windows)]
                {
                    use std::os::windows::io::AsRawHandle;
                    use windows_sys::Win32::Storage::FileSystem::{
                        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
                    };
                    let file = fs::File::open(&path).map_err(|_| "Cannot inspect local file")?;
                    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
                    // SAFETY: handle is live, and fields are read only after API success.
                    if unsafe {
                        GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr())
                    } == 0
                        || unsafe { info.assume_init() }.nNumberOfLinks != 1
                    {
                        return Err("Hard-linked or unverifiable local file".into());
                    }
                }
                files.push(path);
            } else {
                return Err("Special files are not allowed in a local vault".into());
            }
        }
    }
    Ok(files)
}

/// Test-only scratch root: the OS temp dir with platform-level symlinks resolved.
/// macOS exposes `std::env::temp_dir()` as `/var/folders/..`, and `/var` is a
/// symlink to `/private/var`, so the strict no-symlink policy above (correctly)
/// rejects it. Production paths come from the OS app-data resolver and are not
/// affected; tests must start from the resolved directory instead of weakening
/// the policy. Windows is left as-is: `canonicalize` would add a `\\?\` prefix.
#[cfg(test)]
pub(crate) fn test_temp_root() -> PathBuf {
    let base = std::env::temp_dir();
    #[cfg(unix)]
    {
        fs::canonicalize(&base).expect("resolve OS temp dir")
    }
    #[cfg(not(unix))]
    {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `canonicalize()` returns verbatim (`\\?\`) paths on Windows; the
    /// prefix-only intermediate (`\\?\C:`) once failed with os error 1 and
    /// broke every check underneath it (live defect 2026-11-08, surfaced by
    /// the Training tab's consent read). The walk must inspect every real
    /// component while skipping only the bare prefix form.
    #[cfg(windows)]
    #[test]
    fn canonicalized_verbatim_roots_are_walkable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let canon = dir.path().canonicalize().expect("canonicalize");
        let verbatim = canon.to_string_lossy();
        assert!(
            verbatim.starts_with("\\\\?\\"),
            "this machine normalizes tempfile roots to verbatim paths; got {:?}",
            verbatim
        );
        let target = canon.join("training-workload-policy");
        checked_path(&target).expect("the verbatim-root walk must pass");
        // The escape/traversal guard keeps working through verbatim roots.
        // Built as a literal string on purpose: `PathBuf::join("..")` resolves
        // `..` lexically against a verbatim base at build time, which would
        // silently produce a legitimate sibling path instead of a traversal.
        let outside: PathBuf = format!("{}\\..\\..\\escaped", canon.to_string_lossy()).into();
        assert!(checked_path(&outside).is_err());
        assert!(checked_path(std::path::Path::new("relative.gguf")).is_err());
    }
    fn temp() -> PathBuf {
        let p = test_temp_root().join(format!(
            "local-root-policy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        private_dir(&p).unwrap();
        p
    }
    #[test]
    fn requires_absolute_and_rejects_traversal() {
        assert!(checked_path(Path::new("relative")).is_err());
        assert!(checked_path(&test_temp_root().join("a/../b")).is_err());
    }
    #[test]
    fn derives_distinct_roots_without_writing() {
        let p = temp();
        let (r, s) = roots(&p).unwrap();
        assert_ne!(r, s);
        assert!(!present(&r));
        assert!(!present(&s));
        fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn exclusive_creation_refuses_even_an_empty_existing_directory() {
        let p = temp();
        assert!(claim_private_dir(&p).is_err());
        assert!(p.is_dir());
        fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn refuses_existing_file_without_deletion() {
        let p = temp();
        let f = p.join("file");
        fs::write(&f, b"keep").unwrap();
        assert!(private_dir(&f).is_err());
        assert_eq!(fs::read(f).unwrap(), b"keep");
        fs::remove_dir_all(p).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn refuses_symlink_and_dangling_link_and_hardlink() {
        use std::os::unix::fs::symlink;
        let p = temp();
        symlink(p.join("missing"), p.join("link")).unwrap();
        assert!(present(&p.join("link")));
        assert!(checked_path(&p.join("link/new")).is_err());
        assert!(checked_tree(&p).is_err());
        fs::remove_file(p.join("link")).unwrap();
        fs::write(p.join("a"), b"keep").unwrap();
        fs::hard_link(p.join("a"), p.join("b")).unwrap();
        assert!(checked_tree(&p).is_err());
        fs::remove_dir_all(p).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn rejects_shared_writable_app_data_parent() {
        use std::os::unix::fs::PermissionsExt;
        let p = temp();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o770)).unwrap();
        assert!(roots(&p.join("future-app-dir")).is_err());
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(roots(&p.join("future-app-dir")).is_ok());
        fs::remove_dir_all(p).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn refuses_broad_existing_permissions_without_chmod() {
        use std::os::unix::fs::PermissionsExt;
        let p = temp();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(private_dir(&p).is_err());
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o755
        );
        fs::remove_dir_all(p).unwrap();
    }
}
