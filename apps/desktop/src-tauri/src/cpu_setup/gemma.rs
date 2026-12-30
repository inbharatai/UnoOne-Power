//! SmartDeploy acquisition for the two desktop Gemma options.
//! Each includes its matching projector. Register as an owner model, never
//! as a publisher-qualified pair. The normal measured load gates still apply.
use super::{archive, install, session};
use crate::{
    desktop_model_policy::{evaluate, Tier},
    llama::{register_user_models, ModelInfo},
    local_install as disk,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

const GIB: u64 = 1 << 30;
struct FileSpec {
    file: &'static str,
    url: &'static str,
    len: u64,
    sha: &'static str,
}
struct OptionSpec {
    id: &'static str,
    tier: Tier,
    model: FileSpec,
    vision: FileSpec,
}
const OPTIONS: [OptionSpec; 2] = [
    OptionSpec {
        id: "e4b", tier: Tier::E4B,
        model: FileSpec {
            file: "gemma-4-E4B-it-Q4_K_M.gguf",
            url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/gemma-4-E4B-it-Q4_K_M.gguf",
            len: 4977171584, sha: "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87",
        },
        vision: FileSpec {
            file: "mmproj-BF16.gguf",
            url: "https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF/resolve/bfc15c382204943c3a8fff0c750b94ae2364d7a3/mmproj-BF16.gguf",
            len: 991552320, sha: "ee01cba03fd9c71ea2ea722225d24a84f72e7197714367e550ef705ef8851bc6",
        },
    },
    OptionSpec {
        id: "12b", tier: Tier::TwelveB,
        model: FileSpec {
            file: "gemma-4-12B-it-Q4_K_M.gguf",
            url: "https://huggingface.co/bartowski/gemma-4-12B-it-GGUF/resolve/616ec4c40ea22ac4430d1bc456752bf99d87f41a/gemma-4-12B-it-Q4_K_M.gguf",
            len: 7662531872, sha: "d333b368be6cd655563fce18aede26027e208fdb13816d35eb06983ce054044b",
        },
        vision: FileSpec {
            file: "mmproj-gemma-4-12B-it-BF16.gguf",
            url: "https://huggingface.co/ggml-org/gemma-4-12B-it-GGUF/resolve/a29b2a6b584a5bdcb672ccdcda99ea9faeacc51a/mmproj-gemma-4-12B-it-BF16.gguf",
            len: 175115616, sha: "9b1edfa05b634728ca4bfd60b4e6b278e95166c078fa54ae4fa83e680112fd1d",
        },
    },
];

#[derive(Serialize)]
pub struct Choice {
    id: &'static str,
    bytes: u64,
    present: bool,
    partial: u64,
    fits: bool,
    min_ram: u64,
    comfortable: bool,
}
#[derive(Serialize)]
pub struct Device {
    total: u64,
    available: u64,
    free: u64,
    runtime: bool,
    choices: Vec<Choice>,
}
fn assess(root: &Path, total: u64, available: u64, free: u64) -> Device {
    let choices = OPTIONS
        .iter()
        .map(|o| {
            // Pre-download estimate only. Model metadata and live resources
            // are measured by the existing admission path before serving.
            let report = evaluate(
                o.tier,
                total as f64 / GIB as f64,
                o.model.len as f64 / GIB as f64,
                o.vision.len as f64 / GIB as f64,
                if o.id == "12b" { 1.6 } else { 0.5 },
            );
            let dir = root.join("SmartDeploy").join(o.id);
            let present = [&o.model, &o.vision].iter().all(|spec| {
                fs::metadata(dir.join(spec.file)).is_ok_and(|m| m.is_file() && m.len() == spec.len)
            });
            let stage = pending(&root.join("SmartDeploy"), o);
            let partial = if !present && disk::present(&stage) {
                [&o.model, &o.vision]
                    .iter()
                    .map(|spec| partial_len(&stage.join(spec.file), spec.len))
                    .sum()
            } else {
                0
            };
            Choice {
                partial,
                id: o.id,
                bytes: o.model.len + o.vision.len,
                present,
                fits: report.fits_total,
                min_ram: report.minimum_total_gib as u64,
                comfortable: available as f64 >= report.required_gib * GIB as f64,
            }
        })
        .collect();
    Device {
        total,
        available,
        free,
        choices,
        runtime: root.join("RUNTIMES/WINDOWS/CPU/llama-server.exe").is_file(),
    }
}
async fn scan(root: &Path) -> Device {
    let d = crate::provisioning_probe::cpu_probe(root).await;
    assess(
        root,
        d.total_ram_bytes.measured().copied().unwrap_or(0),
        d.available_ram_bytes.measured().copied().unwrap_or(0),
        d.usable_storage_bytes.measured().copied().unwrap_or(0),
    )
}
#[tauri::command]
pub async fn desktop_model_choices(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Device, String> {
    let (root, check) = session(&app, &window)?;
    let result = scan(&root).await;
    check()?;
    Ok(result)
}

static BUSY: AtomicBool = AtomicBool::new(false);
static CANCEL: AtomicBool = AtomicBool::new(false);
struct Transfer;
impl Drop for Transfer {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}
#[tauri::command]
pub fn cancel_desktop_setup(window: tauri::WebviewWindow) -> Result<(), String> {
    crate::require_main(&window)?;
    CANCEL.store(true, Ordering::SeqCst);
    Ok(())
}

fn verified_copy(
    spec: &FileSpec,
    input: impl Read,
    out: impl Write,
    tick: &mut impl FnMut(u64) -> Result<(), String>,
) -> Result<(), String> {
    let mut sha = Sha256::new();
    let mut remaining = spec.len;
    stream(input, out, &mut sha, &mut remaining, tick)?;
    if remaining != 0 || hex::encode(sha.finalize()) != spec.sha {
        return Err(format!(
            "{} did not pass length and SHA-256 checks. No files replaced.",
            spec.file
        ));
    }
    Ok(())
}

fn stream(
    mut input: impl Read,
    mut out: impl Write,
    sha: &mut Sha256,
    remaining: &mut u64,
    tick: &mut impl FnMut(u64) -> Result<(), String>,
) -> Result<(), String> {
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = input
            .read(&mut buf)
            .map_err(|_| "Model transfer interrupted. Check your connection and retry.")?;
        if n == 0 {
            break;
        }
        *remaining = remaining
            .checked_sub(n as u64)
            .ok_or("Unexpected file length")?;
        out.write_all(&buf[..n])
            .map_err(|_| "Could not write the model. Check free space.")?;
        sha.update(&buf[..n]);
        tick(n as u64)?;
    }
    Ok(())
}

// Private staging is outside discovery. Count only bytes in ordinary files.
// Size is for the progress display and disk budget, never a trust decision.
fn pending(parent: &Path, spec: &OptionSpec) -> std::path::PathBuf {
    parent.join(format!(".partial-{}-{}", spec.id, &spec.model.sha[..12]))
}
fn partial_len(path: &Path, expected: u64) -> u64 {
    if crate::provisioning::safe_regular_file(path).is_err() {
        return 0;
    }
    fs::metadata(path)
        .map(|m| m.len())
        .ok()
        .filter(|n| *n <= expected)
        .unwrap_or(0)
}

fn check_range(
    offset: u64,
    size: u64,
    status: u16,
    content_range: Option<&str>,
) -> Result<(), String> {
    if offset == 0 && status == 200 {
        return Ok(());
    }
    let required = format!("bytes {}-{}/{}", offset, size - 1, size);
    if status == 206 && content_range == Some(required.as_str()) {
        return Ok(());
    }
    Err(
        "The download source did not return the requested bytes. Retry on a direct connection."
            .into(),
    )
}

fn transfer_file(
    client: &reqwest::blocking::Client,
    stage: &Path,
    artifact: &FileSpec,
    progress: &mut impl FnMut(u64) -> Result<(), String>,
) -> Result<(), String> {
    let path = stage.join(artifact.file);
    disk::checked_path(&path)?;
    if disk::present(&path) {
        crate::provisioning::safe_regular_file(&path)?;
    }
    let mut file = fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(&path)
        .map_err(|_| "Cannot open staged model file")?;
    let offset = file
        .metadata()
        .map_err(|_| "Cannot check the partial file")?
        .len();
    if offset > artifact.len {
        return Err("Invalid partial file length. Clear the incomplete download and retry.".into());
    }
    let mut hash = Sha256::new();
    let mut remaining = artifact.len;
    // Re-read and hash the entire prefix on every retry. Nothing from an
    // interrupted session is trusted, even when the file appears complete.
    let prefix = (&mut file).take(offset);
    stream(prefix, std::io::sink(), &mut hash, &mut remaining, progress)?;
    if remaining != artifact.len - offset {
        return Err("Staged file changed during verification.".into());
    }
    if remaining > 0 {
        let mut request = client.get(artifact.url);
        if offset > 0 {
            request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let response = request
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|_| {
                format!(
                    "Cannot download {} from Hugging Face. Retry or add your own GGUF.",
                    artifact.file
                )
            })?;
        check_range(
            offset,
            artifact.len,
            response.status().as_u16(),
            response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok()),
        )?;
        if response.content_length().is_some_and(|n| n != remaining) {
            return Err("The model source returned an unexpected file size.".to_string());
        }
        stream(response, &mut file, &mut hash, &mut remaining, progress)?;
        file.sync_all()
            .map_err(|_| "Could not finish saving model")?;
    }
    if remaining != 0 {
        return Err("Incomplete model transfer. Choose the same model to resume.".into());
    }
    if hex::encode(hash.finalize()) != artifact.sha {
        drop(file);
        // Only a staged file with an invalid digest may be discarded.
        crate::provisioning::safe_regular_file(&path)?;
        fs::remove_file(&path).map_err(|_| "Unable to clear a damaged partial file")?;
        return Err(format!(
            "{} failed SHA-256 verification. Retry the download.",
            artifact.file
        ));
    }
    Ok(())
}

fn add(
    root: &Path,
    spec: &OptionSpec,
    check: &impl Fn() -> Result<(), String>,
    progress: &mut impl FnMut(u64) -> Result<(), String>,
) -> Result<ModelInfo, String> {
    check()?;
    disk::private_owner(root)?;
    let parent = root.join("SmartDeploy");
    disk::private_dir(&parent)?;
    let dest = parent.join(spec.id);
    disk::checked_path(&dest)?;
    let files = [&spec.model, &spec.vision];
    if disk::present(&dest) {
        disk::private_owner(&dest)?;
        for artifact in files {
            let path = dest.join(artifact.file);
            crate::provisioning::safe_regular_file(&path)?;
            verified_copy(
                artifact,
                fs::File::open(path).map_err(|_| "Cannot read existing model")?,
                std::io::sink(),
                progress,
            )?;
        }
    } else {
        let stage = pending(&parent, spec);
        disk::private_dir(&stage)?;
        for entry in fs::read_dir(&stage).map_err(|_| "Cannot inspect staging directory")? {
            let entry = entry.map_err(|_| "Cannot inspect staging file")?;
            if !files
                .iter()
                .any(|x| entry.file_name() == std::ffi::OsStr::new(x.file))
            {
                return Err(
                    "Unexpected file in model staging folder. Nothing was installed.".into(),
                );
            }
            crate::provisioning::safe_regular_file(&entry.path())?;
        }
        let result = (|| {
            let client = reqwest::blocking::Client::builder()
                .https_only(true)
                .connect_timeout(Duration::from_secs(30))
                .timeout(Duration::from_secs(7200))
                .user_agent("UnoOne-Power/0.1")
                .build()
                .map_err(|_| "Cannot start HTTPS client")?;
            for artifact in files {
                check()?;
                transfer_file(&client, &stage, artifact, progress)?;
            }
            check()?;
            fs::rename(&stage, &dest)
                .map_err(|_| "Could not activate the verified files. Retry.".to_string())
        })();
        if result.is_err() && CANCEL.load(Ordering::SeqCst) {
            for item in files {
                let path = stage.join(item.file);
                if crate::provisioning::safe_regular_file(&path).is_ok() {
                    let _ = fs::remove_file(path);
                }
            }
            let _ = fs::remove_dir(&stage);
        }
        result?;
    }
    check()?;
    let path = dest.join(spec.model.file);
    register_user_models(
        root.to_str().ok_or("Invalid storage path")?,
        path.to_str().ok_or("Invalid model path")?,
    )?
    .into_iter()
    .next()
    .ok_or_else(|| "Model registration failed".to_string())
}

// Import only selected GGUF weights and their discovered vision candidates.
// The installation directory is private. Model bytes are ordinary GGUF files,
// separate from encrypted vault records. Never remove or modify the originals.
pub(crate) fn import_ggufs(
    root: &Path,
    input: &str,
    free: u64,
    check: &impl Fn() -> Result<(), String>,
) -> Result<Vec<ModelInfo>, String> {
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    let vault = root.to_str().ok_or("Invalid installation path")?;
    check()?;
    disk::private_owner(root)?;
    let parent = root.join("SmartDeploy");
    disk::private_dir(&parent)?;
    let weights = crate::llama::selected_user_weights(input)?;
    let mut paths = BTreeSet::new();
    for weight in &weights {
        check()?;
        disk::checked_path(weight)?;
        let info = crate::llama::user_model_info(weight).ok_or("Unreadable model metadata")?;
        paths.insert(weight.clone());
        for candidate in info.mmproj_candidates {
            let path = PathBuf::from(candidate);
            if path.parent() != weight.parent() {
                return Err("Projector outside the selected folder".into());
            }
            paths.insert(path);
        }
    }
    let mut needed = GIB;
    let mut sources = vec![];
    for path in paths {
        disk::checked_path(&path)?;
        crate::provisioning::safe_regular_file(&path)?;
        crate::gguf_meta::read_metadata(&path)
            .map_err(|_| "Cannot read the selected GGUF. Choose a complete model.")?;
        let len = fs::metadata(&path).map_err(|_| "Model unavailable")?.len();
        needed = needed.checked_add(len).ok_or("Model folder too large")?;
        sources.push((path, len));
    }
    if weights
        .iter()
        .all(|p| p.starts_with(fs::canonicalize(&parent).unwrap_or_else(|_| parent.clone())))
    {
        check()?;
        return register_user_models(vault, input);
    }
    // Reuse the normal SmartDeploy location for an exact catalog pair.
    let catalog = OPTIONS.iter().find(|spec| {
        weights.len() == 1
            && sources.len() == 2
            && [&spec.model, &spec.vision].iter().all(|f| {
                sources.iter().any(|(p, n)| {
                    p.file_name().and_then(|v| v.to_str()) == Some(f.file) && *n == f.len
                })
            })
    });
    if let Some(spec) = catalog {
        if disk::present(&parent.join(spec.id)) {
            // The normal installer re-verifies both existing files, without a download.
            return add(root, spec, check, &mut |_| check()).map(|model| vec![model]);
        }
    }
    if needed > free {
        return Err(
            "Insufficient space to copy. Free space or uncheck Copy to use the original files."
                .into(),
        );
    }
    let stage = tempfile::Builder::new()
        .prefix(".import-")
        .tempdir_in(&parent)
        .map_err(|_| "Cannot create a private model folder")?;
    // New Windows directories otherwise keep inherited ACLs. Apply the same
    // owner-only policy as downloaded pairs before writing any model bytes.
    disk::restrict_new_subdir(stage.path())?;
    let mut group = Sha256::new();
    let mut verified = vec![];
    for (path, len) in sources {
        check()?;
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("Invalid GGUF name")?;
        let dest = stage.path().join(name);
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dest)
            .map_err(|_| "Cannot create the model copy")?;
        let mut hash = Sha256::new();
        let mut left = len;
        stream(
            fs::File::open(&path).map_err(|_| "Cannot open model")?,
            &mut out,
            &mut hash,
            &mut left,
            &mut |_| check(),
        )?;
        out.sync_all()
            .map_err(|_| "Could not finish saving the model")?;
        drop(out);
        let digest = hex::encode(hash.finalize());
        if left != 0 {
            return Err("Incomplete model copy".into());
        }
        if let Some(spec) = catalog {
            let expected = if name == spec.model.file {
                spec.model.sha
            } else {
                spec.vision.sha
            };
            if digest != expected {
                return Err(
                    "The Gemma files do not match the verified release. Check the source.".into(),
                );
            }
        }
        group.update(name.as_bytes());
        group.update([0]);
        group.update(digest.as_bytes());
        verified.push((name.to_owned(), len, digest));
    }
    let dir = catalog
        .map(|s| s.id.to_string())
        .unwrap_or_else(|| format!("import-{}", hex::encode(group.finalize())));
    let target = parent.join(dir);
    disk::checked_path(&target)?;
    let existing = disk::present(&target);
    if existing {
        disk::private_owner(&target)?;
    }
    let folder = if existing {
        target.as_path()
    } else {
        stage.path()
    };
    for (name, len, digest) in verified {
        let path = folder.join(name);
        crate::provisioning::safe_regular_file(&path)?;
        let mut reread = Sha256::new();
        let mut remaining = len;
        stream(
            fs::File::open(path).map_err(|_| "Missing model copy")?,
            std::io::sink(),
            &mut reread,
            &mut remaining,
            &mut |_| check(),
        )?;
        if remaining != 0 || hex::encode(reread.finalize()) != digest {
            return Err("Stored GGUF failed verification. No files replaced.".into());
        }
    }
    check()?;
    if !existing {
        fs::rename(stage.path(), &target).map_err(|_| "Could not activate model copy")?;
        let _ = stage.keep();
    }
    check()?;
    disk::private_owner(&target)?;
    register_user_models(vault, target.to_str().ok_or("Invalid model folder")?)
}

pub(crate) async fn import_selected(
    app: &tauri::AppHandle,
    window: &tauri::WebviewWindow,
    path: String,
) -> Result<Vec<ModelInfo>, String> {
    let (root, current) = session(app, window)?;
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err("Setup is already running.".into());
    }
    let transfer = Transfer;
    CANCEL.store(false, Ordering::SeqCst);
    let free = scan(&root).await.free;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = transfer;
        import_ggufs(&root, &path, free, &|| {
            current()?;
            if CANCEL.load(Ordering::SeqCst) {
                return Err("Model copy cancelled.".into());
            }
            Ok(())
        })
    })
    .await
    .map_err(|_| "Model import interrupted".to_string())?
}

#[tauri::command]
pub async fn install_desktop_models(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    ids: Vec<String>,
    progress: tauri::ipc::Channel<u64>,
) -> Result<Vec<ModelInfo>, String> {
    let (root, current) = session(&app, &window)?;
    if BUSY.swap(true, Ordering::SeqCst) {
        return Err("A download is already running.".into());
    }
    let transfer = Transfer;
    CANCEL.store(false, Ordering::SeqCst);
    let device = scan(&root).await;
    let specs = plan(&device, &ids)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = transfer;
        let check = || {
            current()?;
            if CANCEL.load(Ordering::SeqCst) {
                return Err(
                    "Setup cancelled. Previously completed models are still available.".to_string(),
                );
            }
            Ok(())
        };
        check()?;
        install(&root, archive()?, check)?;
        let mut done = 0;
        let mut last = std::time::Instant::now();
        let mut models = vec![];
        for spec in specs {
            models.push(add(&root, spec, &check, &mut |n| {
                done += n;
                if last.elapsed().as_millis() >= 250 {
                    check()?;
                    progress.send(done).map_err(|_| "Setup window closed")?;
                    last = std::time::Instant::now();
                }
                Ok(())
            })?);
        }
        Ok(models)
    })
    .await
    .map_err(|_| "Setup worker interrupted".to_string())?
}
fn plan(device: &Device, ids: &[String]) -> Result<Vec<&'static OptionSpec>, String> {
    if ids.is_empty() || ids.len() > 2 || (ids.len() == 2 && ids[0] == ids[1]) {
        return Err("Choose one or both models.".into());
    }
    let mut required = GIB;
    let mut specs = vec![];
    for id in ids {
        let i = OPTIONS
            .iter()
            .position(|o| o.id == id)
            .ok_or("Unknown model option")?;
        let choice = &device.choices[i];
        if !choice.fits {
            return Err(format!(
                "This device needs at least {} GiB RAM for {}.",
                choice.min_ram, id
            ));
        }
        if !choice.present {
            required += choice.bytes.saturating_sub(choice.partial);
        }
        specs.push(&OPTIONS[i]);
    }
    if required > device.free {
        return Err("Check storage. Allow 1 GiB free beyond the requested files.".into());
    }
    Ok(specs)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_or_both_respect_the_existing_hardware_policy_and_combined_space() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let low = assess(&root, 8 * GIB, 6 * GIB, 20 * GIB);
        let both = ["12b".into(), "e4b".into()];
        assert!(plan(&low, &both).is_err());
        assert!(plan(&low, &both[1..]).is_ok());
        let mut high = assess(&root, 24 * GIB, 15 * GIB, 20 * GIB);
        assert_eq!(plan(&high, &both).unwrap()[0].id, "12b");
        assert!(plan(&high, &["other".into()]).is_err());
        assert!(plan(&high, &["12b".into(), "12b".into()]).is_err());
        high.free = 10 * GIB;
        assert!(plan(&high, &both).is_err());
        assert!(plan(&high, &both[..1]).is_ok());
    }
    #[test]
    fn resume_requires_exact_range_and_hash_of_both_parts() {
        assert!(check_range(0, 3, 200, None).is_ok());
        assert!(check_range(1, 3, 200, None).is_err());
        assert!(check_range(1, 3, 206, Some("bytes 1-2/3")).is_ok());
        assert!(check_range(1, 3, 206, Some("bytes 0-2/3")).is_err());
        let mut hash = Sha256::new();
        let mut remaining = 3;
        for part in ["a", "bc"] {
            stream(
                part.as_bytes(),
                std::io::sink(),
                &mut hash,
                &mut remaining,
                &mut |_| Ok(()),
            )
            .unwrap();
        }
        assert_eq!(remaining, 0);
        assert_eq!(hash.finalize(), Sha256::digest(b"abc"));
    }

    #[test]
    fn complete_staging_file_must_be_reverified_without_a_download() {
        let root = disk::test_temp_root().join(format!("resume-{}", uuid::Uuid::new_v4()));
        disk::claim_private_dir(&root).unwrap();
        let file = FileSpec {
            file: "test.gguf",
            url: "",
            len: 3,
            sha: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        let client = reqwest::blocking::Client::new();
        let path = root.join(file.file);
        fs::write(&path, b"abc").unwrap();
        transfer_file(&client, &root, &file, &mut |_| Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        fs::write(&path, b"bad").unwrap();
        assert!(transfer_file(&client, &root, &file, &mut |_| Ok(())).is_err());
        assert!(!path.exists());
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn reject_partial_corrupt_extra_and_cancelled_files() {
        let file = FileSpec {
            file: "fixture",
            url: "",
            len: 3,
            sha: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        };
        for b in ["abc", "ab", "abcd", "bad"] {
            assert_eq!(
                verified_copy(&file, b.as_bytes(), std::io::sink(), &mut |_| Ok(())).is_ok(),
                b == "abc"
            );
        }
        assert!(
            verified_copy(&file, "abc".as_bytes(), std::io::sink(), &mut |_| Err(
                "cancel".into()
            ))
            .is_err()
        );
    }
    #[test]
    #[ignore = "requires offline 12B projector fixture and HTTPS for the final 64 KiB"]
    fn resume_live_projector() {
        let fixtures =
            std::path::PathBuf::from(std::env::var_os("UNOONE_TEST_DEPLOY_ROOT").unwrap());
        let spec = &OPTIONS[1].vision;
        let root = disk::test_temp_root().join(format!("resume-live-{}", uuid::Uuid::new_v4()));
        disk::claim_private_dir(&root).unwrap();
        let dest = root.join(spec.file);
        fs::copy(fixtures.join("SmartDeploy/12b").join(spec.file), &dest).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&dest)
            .unwrap()
            .set_len(spec.len - 65536)
            .unwrap();
        let client = reqwest::blocking::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(120))
            .build()
            .unwrap();
        let mut count = 0;
        let result = transfer_file(&client, &root, spec, &mut |n| {
            count += n;
            Ok(())
        });
        fs::remove_dir_all(root).unwrap();
        result.unwrap();
        assert_eq!(count, spec.len);
    }

    #[test]
    #[ignore = "requires isolated UNOONE_TEST_DEPLOY_ROOT and network access or matching files"]
    fn real_gemma_pair() {
        let root = std::path::PathBuf::from(std::env::var_os("UNOONE_TEST_DEPLOY_ROOT").unwrap());
        // Use a fresh, app-owned root even when the offline fixtures are
        // in a regular download folder. Never change that folder's ACLs.
        let fixtures = root;
        let root = disk::test_temp_root().join(format!("deploy-{}", uuid::Uuid::new_v4()));
        disk::claim_private_dir(&root).unwrap();
        disk::private_dir(&root.join("SmartDeploy")).unwrap();
        for spec in &OPTIONS {
            let rel = Path::new("SmartDeploy").join(spec.id);
            if fixtures.join(&rel).is_dir() {
                disk::claim_private_dir(&root.join(&rel)).unwrap();
                for file in [&spec.model, &spec.vision] {
                    fs::copy(
                        fixtures.join(&rel).join(file.file),
                        root.join(&rel).join(file.file),
                    )
                    .unwrap();
                }
            }
            let mut count = 0;
            let model = add(&root, spec, &|| Ok(()), &mut |n| {
                count += n;
                Ok(())
            })
            .unwrap();
            assert_eq!(count, spec.model.len + spec.vision.len);
            assert!(model.user_provided && model.available && model.mmproj_path.is_some());
            eprintln!("Verified and registered {}", spec.id);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
