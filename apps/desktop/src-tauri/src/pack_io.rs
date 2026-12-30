//! Native export: private directory only, fixed name, no replacement, exact readback.
use crate::local_install;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
const MAX: u64 = 32 * 1024 * 1024;
fn io(e: std::io::Error) -> String {
    format!("UnoPack file: {e}")
}
pub(crate) fn read(path: &Path) -> Result<Vec<u8>, String> {
    local_install::checked_path(path)?;
    crate::provisioning::safe_regular_file(path)?;
    let file = fs::File::open(path).map_err(io)?;
    let n = file.metadata().map_err(io)?.len();
    if n == 0
        || n > MAX
        || !path
            .file_name()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.ends_with(".unopack.json"))
    {
        return Err("Use a local .unopack.json file up to 32 MiB".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX + 1).read_to_end(&mut bytes).map_err(io)?;
    if bytes.len() as u64 != n {
        return Err("Pack length changed".into());
    }
    Ok(bytes)
}
pub(crate) fn write(
    root: &Path,
    bytes: &[u8],
    current: impl Fn() -> bool,
) -> Result<PathBuf, String> {
    if bytes.is_empty() || bytes.len() as u64 > MAX || !current() {
        return Err("Pack is too large or session expired".into());
    }
    let dir = root.join("UnoPack");
    local_install::private_dir(&dir)?;
    let p = dir.join(format!("export-{}.unopack.json", uuid::Uuid::new_v4()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if !current() {
        return Err("Session expired".into());
    }
    let mut file = opts.open(&p).map_err(io)?;
    let result = (|| {
        file.write_all(bytes).map_err(io)?;
        file.sync_all().map_err(io)?;
        drop(file);
        if !current() || read(&p)? != bytes {
            return Err("Session changed or verification failed".to_owned());
        }
        crate::provisioning::sync_directory(&dir)
    })();
    if let Err(e) = result {
        return Err(if fs::remove_file(&p).is_ok() {
            e
        } else {
            format!("{e}. Check the private UnoPack folder for a partial plaintext file.")
        });
    }
    Ok(p)
}
#[test]
fn local_copy_requires_live_owner_and_never_replaces() {
    let d = tempfile::tempdir_in(local_install::test_temp_root()).unwrap();
    let root = d.path();
    let path = write(root, b"one", || true).unwrap();
    let other = write(root, b"two", || true).unwrap();
    assert_ne!(path, other);
    assert_eq!(read(&path).unwrap(), b"one");
    let before = std::cell::Cell::new(0);
    assert!(write(root, b"late", || {
        before.set(before.get() + 1);
        before.get() < 3
    })
    .is_err());
    assert_eq!(root.join("UnoPack").read_dir().unwrap().count(), 2);
    assert!(read(&root.join("not-a-pack")).is_err());
}
