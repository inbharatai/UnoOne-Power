//! Opt-in CPU setup. Only the fixed upstream archive can supply files.
//! This does not accept model paths, caller-provided URLs or publisher keys.
use crate::{local_install as disk, startup::StartupCoordinator, DesktopVaultState};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read},
    path::Path,
    sync::atomic::Ordering,
    time::Duration,
};

const NAME: &str = "llama-b13171-bin-win-cpu-x64.zip";
const URL: &str = "https://github.com/ggml-org/llama.cpp/releases/download/b13171/llama-b13171-bin-win-cpu-x64.zip";
const SIZE: usize = 25_741_203;
const SHA: &str = "5d91f747a77f5418ba825ec7f6b7a51c31fdbada720a51ad6ba3c3982525fbef";
const FILES: &[&str] = &[
    "ggml-base.dll",
    "ggml-cpu-alderlake.dll",
    "ggml-cpu-cannonlake.dll",
    "ggml-cpu-cascadelake.dll",
    "ggml-cpu-cooperlake.dll",
    "ggml-cpu-haswell.dll",
    "ggml-cpu-icelake.dll",
    "ggml-cpu-ivybridge.dll",
    "ggml-cpu-piledriver.dll",
    "ggml-cpu-sandybridge.dll",
    "ggml-cpu-sapphirerapids.dll",
    "ggml-cpu-skylakex.dll",
    "ggml-cpu-sse42.dll",
    "ggml-cpu-x64.dll",
    "ggml-cpu-zen4.dll",
    "ggml-rpc.dll",
    "ggml.dll",
    "libomp.dll",
    "LICENSE-LLVM-OpenMP",
    "llama-common.dll",
    "llama-server-impl.dll",
    "llama-server.exe",
    "llama.dll",
    "mtmd.dll",
];

fn verified(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() != SIZE || hex::encode(Sha256::digest(bytes)) != SHA {
        return Err(format!(
            "Runtime verification failed. Check the SHA-256 of {NAME} and retry."
        ));
    }
    Ok(())
}

fn archive() -> Result<Vec<u8>, String> {
    let beside = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name(NAME);
    let mut data = Vec::with_capacity(SIZE);
    if disk::present(&beside) {
        if !beside.is_file() {
            return Err(format!("Expected a file named {NAME}."));
        }
        fs::File::open(beside)
            .and_then(|f| f.take(SIZE as u64 + 1).read_to_end(&mut data))
            .map_err(|e| e.to_string())?;
    } else {
        let failure = || {
            format!("Download failed. Retry or place {NAME} beside UnoOne Power for offline setup.")
        };
        reqwest::blocking::Client::builder()
            .https_only(true)
            .timeout(Duration::from_secs(180))
            .user_agent("UnoOne-Power/0.1")
            .build()
            .and_then(|client| client.get(URL).send())
            .and_then(|r| r.error_for_status())
            .map_err(|_| failure())?
            .take(SIZE as u64 + 1)
            .read_to_end(&mut data)
            .map_err(|_| failure())?;
    }
    verified(&data)?;
    Ok(data)
}

fn install(
    root: &Path,
    bytes: Vec<u8>,
    check_session: impl Fn() -> Result<(), String>,
) -> Result<String, String> {
    verified(&bytes)?;
    check_session()?;
    disk::private_owner(root)?;
    let runtimes = root.join("RUNTIMES");
    disk::private_dir(&runtimes)?;
    let parent = runtimes.join("WINDOWS");
    disk::private_dir(&parent)?;
    let dest = parent.join("CPU");
    disk::checked_path(&dest)?;
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
    if disk::present(&dest) {
        disk::private_owner(&dest)?;
        for &name in FILES {
            let file = dest.join(name);
            disk::checked_path(&file)?;
            let mut expected = zip.by_name(name).map_err(|e| e.to_string())?;
            let mut original = Vec::new();
            expected
                .read_to_end(&mut original)
                .map_err(|e| e.to_string())?;
            if !file.is_file()
                || file.metadata().map(|m| m.len()).unwrap_or(0) != expected.size()
                || fs::read(file).ok().as_deref() != Some(original.as_slice())
            {
                return Err("A different or incomplete CPU runtime exists. Nothing was replaced. See the troubleshooting guide.".into());
            }
        }
        return Ok("CPU runtime already installed. All required files match b13171.".into());
    }
    let stage = parent.join(format!(".cpu-{}", uuid::Uuid::new_v4()));
    disk::claim_private_dir(&stage)?;
    let result = (|| {
        for &name in FILES {
            let mut item = zip.by_name(name).map_err(|e| e.to_string())?;
            let mut out = fs::File::create_new(stage.join(name)).map_err(|e| e.to_string())?;
            let n = std::io::copy(&mut item, &mut out).map_err(|e| e.to_string())?;
            if n != item.size() {
                return Err("Incomplete runtime file".into());
            }
            out.sync_all().map_err(|e| e.to_string())?;
        }
        check_session()?;
        fs::rename(&stage, &dest).map_err(|e| format!("Could not activate CPU runtime: {e}"))?;
        Ok("Verified and installed CPU runtime b13171. Add a GGUF under Available Models, then load it.".to_string())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

pub mod gemma;

fn session(
    app: &tauri::AppHandle,
    window: &tauri::WebviewWindow,
) -> Result<
    (
        std::path::PathBuf,
        impl Fn() -> Result<(), String> + Send + 'static,
    ),
    String,
> {
    use tauri::Manager;
    crate::require_main(window)?;
    if !cfg!(all(windows, target_arch = "x86_64")) {
        return Err("CPU setup requires Windows x64.".into());
    }
    let (root, _) = crate::local_roots(app)?;
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    let app = app.clone();
    let result_root = root.clone();
    let check = move || {
        let state = app.state::<DesktopVaultState>();
        if !app.state::<StartupCoordinator>().is_local()
            || !state.is_unlocked_mirror()
            || Path::new(state.vault_root.lock().map_err(|_| "Vault busy")?.as_str()) != root
            || epoch != state.lock_epoch.load(Ordering::SeqCst)
        {
            return Err("Unlock the local vault and retry.".to_string());
        }
        Ok(())
    };
    check()?;
    Ok((result_root, check))
}

#[tauri::command]
pub async fn install_cpu_runtime(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<String, String> {
    let (root, check) = session(&app, &window)?;
    tauri::async_runtime::spawn_blocking(move || {
        check()?;
        install(&root, archive()?, check)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_partial_and_wrong_content() {
        assert!(verified(b"partial").is_err());
        assert!(verified(&vec![0u8; SIZE]).is_err());
    }

    #[test]
    #[ignore = "requires UNOONE_TEST_CPU_ZIP pointing to the official b13171 ZIP"]
    fn verified_setup() {
        let root = disk::test_temp_root().join(format!("runtime-{}", uuid::Uuid::new_v4()));
        disk::private_dir(&root).unwrap();
        let data = fs::read(std::env::var_os("UNOONE_TEST_CPU_ZIP").unwrap()).unwrap();
        let cpu = root.join("RUNTIMES/WINDOWS/CPU");
        let checks = std::cell::Cell::new(0);
        assert!(install(&root, data.clone(), || {
            checks.set(checks.get() + 1);
            if checks.get() == 2 {
                Err("locked".into())
            } else {
                Ok(())
            }
        })
        .is_err());
        assert!(!cpu.exists());
        install(&root, data.clone(), || Ok(())).unwrap();
        install(&root, data.clone(), || Ok(())).unwrap();
        let exe = cpu.join("llama-server.exe");
        fs::write(&exe, b"changed").unwrap();
        assert!(install(&root, data, || Ok(())).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"changed");
        fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    #[ignore = "requires the official CPU ZIP, UNOONE_TEST_GGUF and UNOONE_TEST_GGUF_SHA256"]
    async fn local_answer() {
        use crate::llama::{register_user_models, ModelConfig, ModelManager};
        let root = disk::test_temp_root().join(format!("power-{}", uuid::Uuid::new_v4()));
        disk::private_dir(&root).unwrap();
        let data = fs::read(std::env::var_os("UNOONE_TEST_CPU_ZIP").unwrap()).unwrap();
        install(&root, data, || Ok(())).unwrap();
        let vault = root.to_str().unwrap();
        let model = std::env::var("UNOONE_TEST_GGUF").unwrap();
        let digest = std::env::var("UNOONE_TEST_GGUF_SHA256").unwrap();
        let vision = std::env::var("UNOONE_TEST_VISION_SHA256").ok();
        let models = if std::env::var_os("UNOONE_TEST_COPY").is_some() {
            gemma::import_ggufs(&root, &model, u64::MAX, &|| Ok(())).unwrap()
        } else {
            register_user_models(vault, &model).unwrap()
        };
        assert_eq!(models.len(), 1);
        let config = ModelConfig {
            model_path: models[0].path.clone(),
            mmproj_path: vision
                .as_ref()
                .map(|_| models[0].mmproj_path.clone().expect("matching vision file")),
            gpu_layers: 0,
            threads: 4,
            ..Default::default()
        };
        if let Some(pin) = &vision {
            crate::llama::verify_test_pair(vault, &config, &digest, pin);
        }
        let manager = ModelManager::new();
        let port = manager
            .start_server(
                &config,
                vault,
                &inbharat_harness_core::CancellationToken::new(),
                Some(&digest),
            )
            .await
            .expect("start the production model server");
        let reply: serde_json::Value = reqwest::Client::builder().no_proxy()
            .timeout(Duration::from_secs(180)).build().unwrap()
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth(manager.loopback_api_key().unwrap())
            .json(&serde_json::json!({
                "messages":[{"role":"user","content":"What is 17 plus 25? Give only the two digits."}],
                "temperature":0, "max_tokens":512, "stream":false,
                "chat_template_kwargs":{"enable_thinking":false}, "reasoning_budget":0
            })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
        // A successful text request alone does not prove that the vision file works.
        let colour = if vision.is_some() {
            use base64::Engine;
            let mut bytes = vec![];
            {
                let mut encoder = png::Encoder::new(&mut bytes, 96, 96);
                encoder.set_color(png::ColorType::Rgb);
                encoder.set_depth(png::BitDepth::Eight);
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&[0u8, 0, 255].repeat(96 * 96))
                    .unwrap();
            }
            let data = base64::engine::general_purpose::STANDARD.encode(bytes);
            let result: serde_json::Value = reqwest::Client::builder().no_proxy()
                .timeout(Duration::from_secs(300)).build().unwrap()
                .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
                .bearer_auth(manager.loopback_api_key().unwrap())
                .json(&serde_json::json!({
                    "messages":[{"role":"user","content":[
                        {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{data}")}},
                        {"type":"text","text":"What is the main color of this image? Reply with just the color in English."}
                    ]}],
                    "temperature":0,"max_tokens":256,"stream":false,
                    "chat_template_kwargs":{"enable_thinking":false},"reasoning_budget":0
                })).send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
            Some(
                result["choices"][0]["message"]["content"]
                    .as_str()
                    .unwrap()
                    .to_lowercase(),
            )
        } else {
            None
        };
        manager.stop_server().unwrap();
        drop(manager);
        fs::remove_dir_all(root).unwrap();
        let text = reply["choices"][0]["message"]["content"].as_str().unwrap();
        assert!(text.contains("42"), "expected 42, got {text:?}");
        if let Some(answer) = colour {
            assert!(answer.contains("blue"), "expected blue, got {answer:?}");
            eprintln!("Verified arithmetic and vision with an admitted model pair");
        }
    }
}
