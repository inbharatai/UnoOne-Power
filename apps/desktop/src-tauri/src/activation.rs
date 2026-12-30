//! A manifest is a selection, never a trust root. A single atomic, no-clobber
//! commit points both roles at one immutable, catalog-addressed flat directory.
use crate::{local_install, provisioning};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use unoone_model_admission::{ArtifactKind, CatalogCandidate};
type Result<T> = std::result::Result<T, String>;
fn io(e: std::io::Error) -> String {
    format!("Local model storage: {e}")
}
const EMBED: &str = "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135";
fn digest(c: &CatalogCandidate) -> Result<String> {
    Ok(hex::encode(Sha256::digest(
        serde_json::to_vec(c).map_err(|e| e.to_string())?,
    )))
}
pub struct Pair {
    pub candidate: CatalogCandidate,
    pub launcher: PathBuf,
    pub embedding: PathBuf,
    pub weights: PathBuf,
    pub context: u32,
    pub kv: String,
    _files: Vec<fs::File>,
}
impl Pair {
    pub(crate) fn matches_weights(&self, digest: &str) -> bool {
        self.candidate
            .artifacts
            .iter()
            .any(|a| a.kind == ArtifactKind::Weights && a.sha256.eq_ignore_ascii_case(digest))
    }
    pub(crate) fn matches_projector(&self, path: Option<&str>) -> bool {
        let declared = self
            .candidate
            .artifacts
            .iter()
            .find(|a| a.kind == ArtifactKind::Projector);
        match (declared, path) {
            (None, None) => true,
            (Some(a), Some(p)) => self
                .weights
                .parent()
                .is_some_and(|d| d.join(&a.id) == Path::new(p)),
            _ => false,
        }
    }
}

pub(crate) fn reserved_weights(root: &Path, path: &Path) -> bool {
    path.starts_with(root.join("model-provisioning-bundles"))
}

// Avoid inheriting launcher overrides, credentials or prompt-bearing server
// logs. Windows needs its system directory and scratch location, not PATH.
pub(crate) fn isolate_child(cmd: &mut std::process::Command) {
    cmd.env_clear();
    for key in ["SystemRoot", "WINDIR", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
}

fn layout(c: &CatalogCandidate) -> Result<(PathBuf, serde_json::Value)> {
    let dir = PathBuf::from("model-provisioning-bundles").join(format!("{}.staged", digest(c)?));
    let pick = |kind| c.artifacts.iter().find(|a| a.kind == kind);
    let w = pick(ArtifactKind::Weights).ok_or("Missing primary weights")?;
    let mut m = serde_json::json!({"name":c.id,"path":dir.join(&w.id),"sha256":w.sha256,"quantisation":w.format});
    if let Some(p) = pick(ArtifactKind::Projector) {
        m["mmproj_path"] = serde_json::json!(dir.join(&p.id));
        m["mmproj_sha256"] = p.sha256.clone().into();
    }
    Ok((
        dir,
        serde_json::json!({"smartdeploy":c,"models":{"desktop":{"primary":m}}}),
    ))
}
fn check(
    root: &Path,
    c: &CatalogCandidate,
    authorized: impl FnOnce(&CatalogCandidate) -> bool,
    embed: &str,
    exe: &str,
    full: bool,
) -> Result<Pair> {
    if !authorized(c)
        || !c.runtime.backend.eq_ignore_ascii_case("cpu")
        || !c.runtime.os.eq_ignore_ascii_case("windows")
    {
        return Err("This release does not authorize this Windows CPU bundle".into());
    }
    let (dir, _) = layout(c)?;
    let dir = root.join(dir);
    local_install::checked_path(&dir)?;
    let mut names = std::collections::BTreeSet::new();
    let mut files = vec![];
    let mut w = None;
    let mut e = None;
    let mut l = None;
    for a in &c.artifacts {
        let id = &a.id;
        if id.is_empty()
            || id.starts_with('.')
            || id.ends_with('.')
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !names.insert(id.to_ascii_lowercase())
        {
            return Err("Unsupported bundle file name".into());
        }
        let p = dir.join(id);
        local_install::checked_path(&p)?;
        provisioning::safe_regular_file(&p)?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        let mut f = options.open(&p).map_err(io)?;
        if f.metadata().map_err(io)?.len() != a.installed_bytes {
            return Err("Bundle file size changed".into());
        }
        if full || !matches!(a.kind, ArtifactKind::Weights | ArtifactKind::Projector) {
            let mut h = Sha256::new();
            let mut buf = vec![0; 256 * 1024];
            loop {
                let n = f.read(&mut buf).map_err(io)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            if hex::encode(h.finalize()) != a.sha256 {
                return Err("Bundle digest changed".into());
            }
        }
        match a.kind {
            ArtifactKind::Weights if w.is_none() => w = Some(p),
            ArtifactKind::Projector => (),
            ArtifactKind::Other
                if a.format == "embedding-gguf" && a.sha256 == embed && e.is_none() =>
            {
                e = Some(p)
            }
            ArtifactKind::Other
                if a.format == "runtime-executable"
                    && id == "llama-server.exe"
                    && a.sha256 == exe
                    && l.is_none() =>
            {
                l = Some(p)
            }
            ArtifactKind::Other if id.ends_with(".dll") => (),
            _ => return Err("Unexpected role, library or executable pin in the model pack".into()),
        }
        files.push(f);
    }
    if fs::read_dir(&dir).map_err(io)?.count() != names.len() {
        return Err("Unexpected model runtime files".into());
    }
    Ok(Pair {
        candidate: c.clone(),
        launcher: l.ok_or("Missing runtime")?,
        weights: w.ok_or("Missing chat model")?,
        embedding: e.ok_or("Missing embedding model")?,
        context: c.memory.context_tokens,
        kv: c.memory.kv_format.clone(),
        _files: files,
    })
}
fn trusted(c: &CatalogCandidate) -> bool {
    provisioning::catalog_contains(c)
}
fn exe_pin() -> &'static str {
    option_env!("UNOONE_EMBED_EXE_SHA256").unwrap_or("")
}
fn commit(root: &Path, manifest: &serde_json::Value, current: impl Fn() -> bool) -> Result<()> {
    let path = root.join("manifest.json");
    let tmp = root.join(format!(".activation-{}", uuid::Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(io)?;
    let outcome = (|| {
        file.write_all(&serde_json::to_vec(manifest).map_err(|e| e.to_string())?)
            .map_err(io)?;
        file.sync_all().map_err(io)?;
        drop(file);
        if !current() {
            return Err("Local setup cancelled".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let wide = |p: &Path| {
                p.as_os_str()
                    .encode_wide()
                    .chain(Some(0))
                    .collect::<Vec<_>>()
            };
            use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
            // No REPLACE_EXISTING: concurrent installs never replace the winner.
            if unsafe {
                MoveFileExW(
                    wide(&tmp).as_ptr(),
                    wide(&path).as_ptr(),
                    MOVEFILE_WRITE_THROUGH,
                )
            } == 0
            {
                return Err(io(std::io::Error::last_os_error()));
            }
        }
        #[cfg(not(windows))]
        {
            fs::hard_link(&tmp, &path).map_err(io)?;
            fs::remove_file(&tmp).map_err(io)?;
        }
        provisioning::sync_directory(root)
    })();
    let _ = fs::remove_file(tmp);
    outcome
}
pub fn install(root: &Path, c: &CatalogCandidate, current: impl Fn() -> bool) -> Result<()> {
    let _pin = check(root, c, trusted, EMBED, exe_pin(), true)?;
    let (_, m) = layout(c)?;
    let path = root.join("manifest.json");
    if local_install::present(&path) {
        provisioning::safe_regular_file(&path)?;
        if fs::metadata(&path).map_err(io)?.len() <= 1048576
            && serde_json::from_slice::<serde_json::Value>(&fs::read(path).map_err(io)?)
                .ok()
                .as_ref()
                == Some(&m)
            && current()
        {
            return Ok(());
        }
        return Err("Another model installation already exists. It was not changed.".into());
    }
    commit(root, &m, current)
}
pub fn open(root: &Path) -> Result<Option<Pair>> {
    let p = root.join("manifest.json");
    match fs::symlink_metadata(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
        Ok(_) => (),
    }
    local_install::checked_path(&p)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1);
    }
    let file = options.open(&p).map_err(io)?;
    let meta = file.metadata().map_err(io)?;
    if !meta.is_file() || meta.len() > 64 * 1024 * 1024 {
        return Err("Invalid model manifest size".into());
    }
    let mut raw = Vec::new();
    (&file)
        .take(meta.len() + 1)
        .read_to_end(&mut raw)
        .map_err(io)?;
    if raw.len() as u64 != meta.len() {
        return Err("Model selection changed".into());
    }
    let m: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| "Invalid model manifest")?;
    let Some(value) = m.get("smartdeploy") else {
        return Ok(None);
    };
    let c: CatalogCandidate =
        serde_json::from_value(value.clone()).map_err(|_| "Invalid model selection")?;
    if m != layout(&c)?.1 {
        return Err("Model selection changed; repair required".into());
    }
    provisioning::safe_regular_file(&p)?;
    let mut pair = check(root, &c, trusted, EMBED, exe_pin(), false)?;
    pair._files.push(file);
    Ok(Some(pair))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_missing_and_ordinary_manifests_allow_legacy_discovery() {
        let temp = tempfile::tempdir_in(local_install::test_temp_root()).unwrap();
        let root = temp.path();
        assert!(matches!(open(root), Ok(None)));
        let path = root.join("manifest.json");
        fs::write(&path, b"{}").unwrap();
        assert!(matches!(open(root), Ok(None)));
        for invalid in [
            "{",
            r#"{"smartdeploy":null}"#,
            r#"{"smartdeploy":{},"models":{}}"#,
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(open(root).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn managed_children_drop_inherited_overrides_without_spawning() {
        let mut cmd = std::process::Command::new("not-a-real-program");
        cmd.env("LLAMA_ARG_HOST", "external")
            .env("HF_TOKEN", "private");
        isolate_child(&mut cmd);
        assert!(cmd.get_envs().all(|(key, _)| matches!(
            key.to_str(),
            Some("SystemRoot" | "WINDIR" | "TEMP" | "TMP")
        )));
    }

    #[test]
    fn two_roles_are_bound_to_one_immutable_publication() {
        let f: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/model-admission/tests/fixtures/admission-v1.json"
        ))
        .unwrap();
        let mut c: CatalogCandidate = serde_json::from_value(f["candidate"].clone()).unwrap();
        c.runtime.backend = "cpu".into();
        c.runtime.os = "windows".into();
        let mut a = c.artifacts[0].clone();
        c.artifacts.clear();
        let h = hex::encode(Sha256::digest(b"test"));
        for (id, kind, format) in [
            ("primary.gguf", ArtifactKind::Weights, "gguf"),
            ("embedding.gguf", ArtifactKind::Other, "embedding-gguf"),
            (
                "llama-server.exe",
                ArtifactKind::Other,
                "runtime-executable",
            ),
            ("cpu.dll", ArtifactKind::Other, "runtime-library"),
        ] {
            a.id = id.into();
            a.kind = kind;
            a.format = format.into();
            a.sha256 = h.clone();
            a.installed_bytes = 4;
            c.artifacts.push(a.clone());
        }
        let temp = tempfile::tempdir_in(local_install::test_temp_root()).unwrap();
        let r = temp.path();
        let (dir, m) = layout(&c).unwrap();
        let dir = r.join(dir);
        fs::create_dir_all(&dir).unwrap();
        for a in &c.artifacts {
            fs::write(dir.join(&a.id), b"test").unwrap();
        }
        assert!(check(r, &c, |_| false, &h, &h, true).is_err());
        let verify = || check(r, &c, |_| true, &h, &h, true);
        {
            let pair = verify().unwrap();
            assert!(pair.matches_weights(&h));
            assert!(!pair.matches_weights("other"));
            assert!(pair.matches_projector(None));
            assert!(!pair.matches_projector(Some("unrelated.gguf")));
            assert!(reserved_weights(r, &pair.weights));
            assert!(!reserved_weights(r, &r.join("MODELS/other.gguf")));
        }
        assert!(commit(r, &m, || false).is_err());
        assert!(!r.join("manifest.json").exists());
        commit(r, &m, || true).unwrap();
        assert!(commit(r, &serde_json::json!({}), || true).is_err());
        assert!(open(r).is_err());
        fs::write(dir.join("extra.dll"), b"test").unwrap();
        assert!(verify().is_err());
        fs::remove_file(dir.join("extra.dll")).unwrap();
        fs::write(dir.join("cpu.dll"), b"edit").unwrap();
        assert!(verify().is_err());
    }
}

// Repair is a separate native decision. Never derive a destination path from a
// mutable record. The only source directory is named by the normalized digest;
// a detached application pack is kept, never recursively removed or executed.
// Capture the exact selector *before* the native prompt. Expired releases
// are repairable, but neither execution nor trust is inferred from this ID.
pub(crate) fn repair_target(root: &Path) -> Result<String> {
    let (raw, _) = repair_record(root)?;
    Ok(hex::encode(Sha256::digest(raw)))
}
fn repair_record(root: &Path) -> Result<(Vec<u8>, PathBuf)> {
    let path = root.join("manifest.json");
    provisioning::safe_regular_file(&path)?;
    if fs::metadata(&path).map_err(io)?.len() > 1048576 {
        return Err("Manifest too large; manual inspection required".into());
    }
    let mut raw = Vec::new();
    fs::File::open(&path)
        .map_err(io)?
        .take(1048577)
        .read_to_end(&mut raw)
        .map_err(io)?;
    if raw.len() > 1048576 {
        return Err("Invalid repair selector size".into());
    }
    let m: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|_| "Cannot identify installation")?;
    let c: CatalogCandidate = serde_json::from_value(m["smartdeploy"].clone())
        .map_err(|_| "Only a managed model selection can be repaired")?;
    let (relative, expected) = layout(&c)?;
    if expected != m {
        return Err("Installation is not a recognized managed pair".into());
    }
    Ok((raw, relative))
}

pub(crate) fn detach(root: &Path, approved: &str, current: impl Fn() -> bool) -> Result<()> {
    let path = root.join("manifest.json");
    let (raw, relative) = repair_record(root)?;
    if hex::encode(Sha256::digest(&raw)) != approved {
        return Err("Repair target changed after confirmation".into());
    }
    let dir = root.join(relative);
    local_install::checked_path(&dir)?;
    let parent = dir.parent().ok_or("No storage parent")?;
    let mut lease = None;
    if parent.try_exists().map_err(io)? {
        local_install::private_owner(parent)?;
        let lock = parent.join("transfer.lock");
        local_install::checked_path(&lock)?;
        if local_install::present(&lock) {
            provisioning::safe_regular_file(&lock)?;
        }
        let f = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock)
            .map_err(io)?;
        f.try_lock()
            .map_err(|_| "Download still active. Try again after stopping it.")?;
        lease = Some(f);
    }
    let id = uuid::Uuid::new_v4();
    let old = root.join(format!("detached-model-{id}.json"));
    let held = parent.join(format!("{id}.retained"));
    if local_install::present(&old)
        || local_install::present(&held)
        || !current()
        || fs::read(&path).map_err(io)? != raw
    {
        return Err("Repair cancelled or selection changed".into());
    }
    // Move the bundle first: a crash leaves the original selector present and
    // unstartable. Repair can be retried without guessing which bytes were valid.
    let exists = dir.try_exists().map_err(io)?;
    if exists {
        local_install::private_owner(&dir)?;
        for e in fs::read_dir(&dir).map_err(io)? {
            provisioning::safe_regular_file(&e.map_err(io)?.path())?;
        }
    }
    // Validate after the final potentially slow ACL and directory scan. From
    // the first rename onwards finish the pair, even if a later Stop arrives.
    if fs::read(&path).map_err(io)? != raw || !current() {
        return Err("Repair cancelled or selection changed before commit".into());
    }
    if exists {
        fs::rename(&dir, &held).map_err(io)?;
        provisioning::sync_directory(parent)?;
    }
    fs::rename(&path, &old).map_err(io)?;
    provisioning::sync_directory(root)?;
    drop(lease);
    Ok(())
}
#[test]
fn repair_cannot_move_unrelated_installation_or_delete_pack() {
    let temp = tempfile::tempdir_in(local_install::test_temp_root()).unwrap();
    let r = temp.path();
    let path = r.join("manifest.json");
    fs::write(&path, b"{}").unwrap();
    assert!(repair_target(r).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{}");
    let f: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../packages/model-admission/tests/fixtures/admission-v1.json"
    ))
    .unwrap();
    let c: CatalogCandidate = serde_json::from_value(f["candidate"].clone()).unwrap();
    let (dir, m) = layout(&c).unwrap();
    let dir = r.join(dir);
    let parent = dir.parent().unwrap();
    local_install::private_dir(parent).unwrap();
    local_install::private_dir(&dir).unwrap();
    fs::write(dir.join("sample"), b"old").unwrap();
    fs::write(&path, serde_json::to_vec(&m).unwrap()).unwrap();
    let approved = repair_target(r).unwrap();
    assert!(detach(r, "other", || true).is_err());
    assert!(dir.exists() && path.exists());
    assert!(detach(r, &approved, || false).is_err());
    assert!(dir.exists() && path.exists());
    let calls = std::cell::Cell::new(0);
    assert!(detach(r, &approved, || {
        calls.set(calls.get() + 1);
        calls.get() == 1
    })
    .is_err());
    assert_eq!(calls.get(), 2);
    assert!(dir.exists() && path.exists());
    let lease = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(parent.join("transfer.lock"))
        .unwrap();
    lease.try_lock().unwrap();
    assert!(detach(r, &approved, || true).is_err());
    assert!(dir.exists() && path.exists());
    drop(lease);
    detach(r, &approved, || true).unwrap();
    assert!(!dir.exists() && !path.exists());
    assert!(fs::read_dir(parent)
        .unwrap()
        .flatten()
        .any(|e| fs::read(e.path().join("sample")).ok().as_deref() == Some(&b"old"[..])));
}
