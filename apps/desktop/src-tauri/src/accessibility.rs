// UnoOne Power — Desktop Accessibility Adapters
// Blind View (screen reader), OCR, camera adapters for desktop
//
// Printed text uses local OCR first. Visual description uses the active local projector.
// Camera access uses Tauri WebView + getUserMedia (Phase 5).

use crate::llama::{Content, ConversationTurn, InferenceRequest, ModelManagerState};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Accessibility feature status — reads real OS accessibility settings
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessibilityStatus {
    pub screen_reader_detected: bool,
    pub high_contrast: bool,
    pub reduced_motion: bool,
    pub font_scale: f32,
    pub screen_reader_name: String,
}

/// OCR result from image/document scan
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrResult {
    pub text: String,
    /// The current multimodal server does not return calibrated OCR confidence.
    pub confidence: Option<f32>,
    pub language: String,
    pub processing_time_ms: u64,
}

/// Blind View description result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlindViewResult {
    pub description: String,
    pub objects: Vec<DetectedObject>,
    /// No calibrated confidence is available from the generative vision model.
    pub confidence: Option<f32>,
}

/// Detected object in an image
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetectedObject {
    pub label: String,
    pub confidence: f32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CameraDevice {
    pub name: String,
    pub device_id: String,
    pub status: String,
}

// Tauri commands

#[tauri::command]
pub fn get_accessibility_status() -> AccessibilityStatus {
    // Detect real OS accessibility settings
    let mut screen_reader_detected = false;
    let mut screen_reader_name = "Unknown".to_string();
    let mut high_contrast = false;
    let reduced_motion = false;
    let font_scale = 1.0;

    if cfg!(target_os = "windows") {
        // Check for Windows screen readers via NVDA/JAWS process detection
        if let Ok(output) =
            crate::console_child::hide_console(&mut std::process::Command::new("tasklist"))
                .args(["/FI", "IMAGENAME eq nvda.exe"])
                .output()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if stdout.contains("nvda.exe") {
                screen_reader_detected = true;
                screen_reader_name = "NVDA".to_string();
            }
        }

        if !screen_reader_detected {
            if let Ok(output) =
                crate::console_child::hide_console(&mut std::process::Command::new("tasklist"))
                    .args(["/FI", "IMAGENAME eq jaws.exe"])
                    .output()
            {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if stdout.contains("jaws.exe") {
                    screen_reader_detected = true;
                    screen_reader_name = "JAWS".to_string();
                }
            }
        }

        // Check Windows high contrast mode via registry
        if let Ok(output) =
            crate::console_child::hide_console(&mut std::process::Command::new("reg"))
                .args([
                    "query",
                    "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Themes",
                    "/v",
                    "CurrentTheme",
                ])
                .output()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            // Simplified check — high contrast themes contain "High Contrast" in path
            high_contrast = stdout.to_lowercase().contains("high contrast");
        }
    } else if cfg!(target_os = "macos") {
        // macOS VoiceOver detection
        if let Ok(output) = std::process::Command::new("defaults")
            .args([
                "read",
                "com.apple.accessibility",
                "ApplicationAccessibilityEnabled",
            ])
            .output()
        {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if stdout.contains("1") {
                screen_reader_detected = true;
                screen_reader_name = "VoiceOver".to_string();
            }
        }
    }

    AccessibilityStatus {
        screen_reader_detected,
        high_contrast,
        reduced_motion,
        font_scale,
        screen_reader_name,
    }
}

/// Prefer bounded non-generative local transcription.
#[path = "vision_file.rs"]
mod vision_file;
#[tauri::command]
pub async fn perform_ocr(
    image_path: String,
    ocr_language: Option<String>,
    app: tauri::AppHandle,
    model_state: tauri::State<'_, ModelManagerState>,
) -> Result<OcrResult, String> {
    let session = crate::speech::MediaSession::capture(&app, None)?;
    let worker = session.clone();
    let permit = vision_file::enter()?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let result = crate::llama::vision::within(end,async move {
    let start = std::time::Instant::now();

    let path=PathBuf::from(&image_path);
    let reader=permit.clone();
    let image_bytes=tauri::async_runtime::spawn_blocking(move||vision_file::read(&path,end,reader)).await.map_err(|_|"Image read interrupted")??;
    worker.check()?;
    #[cfg(not(windows))]
    if ocr_language.is_some(){return Err("The portable pack is a Windows feature".into())}
    #[cfg(windows)]
    let image_bytes = {
        let selection=ocr_language.clone();let worker_permit=permit.clone();
        let (image, read) = tauri::async_runtime::spawn_blocking(move || {
            let _permit=worker_permit;
            if std::time::Instant::now()>=end{return (image_bytes,Some(Err("OCR deadline expired".into())))}
            let read = if let Some(code)=selection.as_deref(){
                Some(crate::windows_ocr::portable_text(&image_bytes,Some(code),true))
            }else if crate::windows_ocr::portable_selected() || crate::windows_ocr::ocr_available() {
                Some(crate::windows_ocr::ocr_image_bytes(&image_bytes))
            }else{None};
            (image_bytes,read)
        }).await.map_err(|_|"OCR worker unavailable")?;
        if let Some(text)=read {
            let text=text?;
            if text.trim().is_empty(){return Err("No printed text recognized. Use Describe for a visual interpretation.".into())}
            return Ok(OcrResult{text,confidence:None,language:ocr_language.or_else(||std::env::var("UNOONE_OCR_LANG").ok()).unwrap_or_else(||"auto".into()),processing_time_ms:start.elapsed().as_millis() as u64});
        }
        image
    };
    let path=PathBuf::from(&image_path);
    // Determine MIME type from extension
    let mime_type = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        _ => "image/png", // default
    };

    let image_base64 = base64::engine::general_purpose::STANDARD.encode(&image_bytes);

    // Send to llama-server with an OCR prompt
    let request = InferenceRequest {
        prompt: String::new(),
        system_prompt: Some("You are an OCR assistant. Transcribe ALL text visible in the image exactly as written. Preserve layout and formatting where possible. Output ONLY the transcribed text, nothing else.".to_string()),
        conversation_history: vec![ConversationTurn {
            role: "user".to_string(),
            content: Content::with_image(
                "Transcribe all text in this image.",
                &image_base64,
                mime_type,
            ),
            tool_calls: None,
            tool_call_id: None,
        }],
        max_tokens: Some(4096),
        temperature: Some(0.1), // Low temperature for accurate transcription
        stop_sequences: None,
        tools: None,
        // Think-off (Gap 2b, 2026-09-16): the prompt demands transcription
        // ONLY, so chain-of-thought can only add latency. Measured live on
        // the describe lane, same template: 44.6 s -> 5.7 s with comparable
        // answer length — OCR is the same shape of call.
        disable_reasoning: Some(true),
        // Single-shot image prompt — no history to trim.
        context_budget: None,
    };

    worker.check()?;
    let manager = model_state
        .manager
        .lock()
        .await
        .clone()
        .ok_or("Model manager not initialized — cannot perform OCR. Start the model first.")?;

    let response = manager
        .send_active_completion(&model_state, &request)
        .await
        .map_err(|e| format!("OCR inference failed: {}", e))?;

    let processing_time_ms = start.elapsed().as_millis() as u64;

    Ok(OcrResult {
        text: format!("Local vision transcription (not independently verified):\n{}", response.text),
        confidence: None,
        language: "auto".to_string(),
        processing_time_ms,
    })
    }).await;
    session.check()?;
    result
}

/// The request shape for one blind-view describe mode. Kept as a plain struct
/// so the prompt/parameter selection is unit-testable without a model server.
pub struct DescribePrompt {
    pub system_prompt: String,
    pub user_prompt: String,
    pub max_tokens: u32,
    pub temperature: f32,
}

/// Prompt/parameters for a describe mode:
/// - `scene_summary` (2026-09-14, blind-aid phone parity): a short spoken
///   scene summary for the live what's-in-front narration loop — it must fit
///   the ~280-char spoken excerpt budget and read naturally when spoken
///   aloud, so it favours objects, positions and visible text over detail.
/// - anything else (the original `detailed` default): the full description
///   used by the Vision Lab's Describe Image button.
pub fn describe_prompt_for(mode: &str) -> DescribePrompt {
    if mode == "scene_summary" {
        // Live-caught 2026-09-16 (defect #44): Gemma 4 emits chain-of-thought
        // into `reasoning_content` before the visible answer. With the old
        // 320-token cap the reasoning alone hit the budget (finish_reason
        // "length") and `content` came back EMPTY — the whole blind-aid
        // describe lane silently spoke nothing. Measured on the live staged
        // drive: reasoning + a 60-word answer needs ~620 completion tokens,
        // so 1024 leaves sampling headroom. Speakable length stays enforced
        // by the prompt ("under 60 words"), not by this cap.
        DescribePrompt {
            // "Answer immediately in one breath" is measured, not stylistic: on
            // the live drive it cut total completion tokens 619 -> 385 (~30%
            // faster wall-clock for the narration loop) with identical
            // answer quality, because Gemma spends fewer tokens on planning.
            system_prompt: "You are a blind navigation assistant. Describe what the camera shows in 2 to 4 short sentences: the main objects in front of the user and where they are (left, centre, right, near, far), any text visible, and anything the user might need to avoid or attend to. Answer immediately in one breath — no planning, no preamble, no headings, no lists, and never mention that you are an AI or that this is an image or camera feed. Keep the whole reply under 60 words.".to_string(),
            user_prompt: "What is in front of me right now?".to_string(),
            max_tokens: 1024,
            temperature: 0.3,
        }
    } else {
        DescribePrompt {
            system_prompt: "You are a visual accessibility assistant for blind and low-vision users. Describe images in detail, focusing on:\n1. Main subject and scene\n2. Text visible in the image\n3. Colors and spatial layout\n4. People, objects, and their positions\n5. Any important details a blind person would want to know\nBe concise but thorough. Avoid phrases like 'I can see' or 'the image shows'.".to_string(),
            user_prompt: "Describe this image in detail for a visually impaired person.".to_string(),
            max_tokens: 2048,
            temperature: 0.7,
        }
    }
}

/// Describe an image for a visually impaired user by sending it to llama-server.
/// Uses the Gemma multimodal model with a detailed description prompt.
/// `mode` selects the prompt shape: "scene_summary" for the live blind-aid
/// narration loop (short, spoken-friendly), any other value (or None) for
/// the original detailed description.
#[tauri::command]
pub async fn describe_image(
    image_path: String,
    mode: Option<String>,
    app: tauri::AppHandle,
    model_state: tauri::State<'_, ModelManagerState>,
) -> Result<BlindViewResult, String> {
    let session = crate::speech::MediaSession::capture(&app, None)?;
    let worker = session.clone();
    let permit = vision_file::enter()?;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let result = crate::llama::vision::within(end, async move {
        let path = PathBuf::from(&image_path);
        let reader = permit.clone();
        let image_bytes =
            tauri::async_runtime::spawn_blocking(move || vision_file::read(&path, end, reader))
                .await
                .map_err(|_| "Image read interrupted")??;
        worker.check()?;
        let path = PathBuf::from(&image_path);
        // Determine MIME type from extension
        let mime_type = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "bmp" => "image/bmp",
            _ => "image/png",
        };

        let image_base64 = base64::engine::general_purpose::STANDARD.encode(&image_bytes);

        // Send to llama-server with the mode's prompt. "scene_summary" is the
        // phone-parity blind-aid voice: short, spoken-friendly scene narration for
        // the live loop. Any other mode (or None) keeps the original detailed
        // description.
        let prompt = describe_prompt_for(mode.as_deref().unwrap_or("detailed"));
        let request = InferenceRequest {
            prompt: String::new(),
            system_prompt: Some(prompt.system_prompt.clone()),
            conversation_history: vec![ConversationTurn {
                role: "user".to_string(),
                content: Content::with_image(&prompt.user_prompt, &image_base64, mime_type),
                tool_calls: None,
                tool_call_id: None,
            }],
            max_tokens: Some(prompt.max_tokens),
            temperature: Some(prompt.temperature),
            stop_sequences: None,
            tools: None,
            // Think-off (Gap 2b, 2026-09-16): the single biggest latency win in
            // the blind-aid lane. Live A/B on the staged drive, this exact
            // scene_summary prompt shape: think-on 376 completion tokens /
            // 44.6 s wall; think-off 55 tokens / 5.7 s — ~8x faster with
            // comparable answer length (215 -> 245 chars) and zero
            // reasoning_content. A blind user presses "What's in front of me?"
            // and this is the difference between waiting ~45 s and ~6 s.
            disable_reasoning: Some(true),
            // Single-shot image prompt — no history to trim; the granted window
            // is enforced by start_server's -c clamp.
            context_budget: None,
        };

        worker.check()?;
        let manager = model_state.manager.lock().await.clone().ok_or(
            "Model manager not initialized — cannot describe image. Start the model first.",
        )?;

        let response = manager
            .send_active_completion(&model_state, &request)
            .await
            .map_err(|e| format!("Image description failed: {}", e))?;

        // Live-caught 2026-09-16 (defect #44): an empty visible reply must never
        // surface as success — the blind-aid lane would speak nothing and look
        // healthy. Gemma 4 can spend the whole token budget on reasoning_content
        // (e.g. when the budget is too small or sampling runs long); that is an
        // error the user must hear about, not silence. Gap 4: the extracted
        // `reasoning` field now tells the two failure shapes apart so the error
        // says what actually happened.
        if response.text.trim().is_empty() {
            let detail = match &response.reasoning {
                Some(r) => format!(
                    "The model returned no visible description (its reasoning consumed the \
                 token budget — {} reasoning chars were produced but no answer). Try \
                 again, or raise the description token budget.",
                    r.len()
                ),
                None => "The model returned no visible description and no reasoning — \
                     the completion came back empty. Try again."
                    .to_string(),
            };
            return Err(detail);
        }

        Ok(BlindViewResult {
            description: response.text,
            objects: Vec::new(), // Object detection is not available without a separate model
            confidence: None,
        })
    })
    .await;
    session.check()?;
    result
}

/// Save a captured camera frame (a `data:image/jpeg;base64,...` data URL from
/// the Vision Lab's canvas snapshot) to a file the vision pipeline can read,
/// and return its path. Live-caught 2026-09-12 (defect #19): captured frames
/// used to live only as DOM thumbnails — a blind user's snapshot could never
/// reach `describe_image`/`perform_ocr`, which take a file path. Snapshots are
/// written to the host temp area (never the read-mostly vault package).
/// Async (defect #23 family): sync commands run on the main/UI thread and a
/// blocked UI thread drops the immediately-following describe/OCR IPC request.
#[tauri::command]
pub async fn save_vision_snapshot(
    app: tauri::AppHandle,
    data_url: String,
) -> Result<String, String> {
    capture_artifact(&app, move || save_snapshot(data_url)).await
}

async fn capture_artifact(
    app: &tauri::AppHandle,
    work: impl FnOnce() -> Result<String, String> + Send + 'static,
) -> Result<String, String> {
    let session = crate::speech::MediaSession::capture(app, None)?;
    let permit = vision_file::enter()?;
    let worker = session.clone();
    let path = tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        worker.check()?;
        work()
    })
    .await
    .map_err(|_| "Capture interrupted")??;
    if let Err(error) = session.check() {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

const MAX_SNAPSHOT: usize = 20 * 1024 * 1024;
fn save_snapshot(data_url: String) -> Result<String, String> {
    if data_url.len() > MAX_SNAPSHOT.div_ceil(3) * 4 + 32 {
        return Err("Snapshot exceeds 20 MiB".into());
    }
    let (header, payload) = data_url.split_once(',').ok_or("Malformed snapshot")?;
    let extension = match header {
        "data:image/png;base64" => "png",
        "data:image/jpeg;base64" => "jpg",
        "data:image/gif;base64" => "gif",
        "data:image/webp;base64" => "webp",
        "data:image/bmp;base64" => "bmp",
        _ => return Err("Unsupported snapshot format".into()),
    };
    let image_bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|e| format!("Snapshot payload is not valid base64: {e}"))?;
    write_vision_artifact("snapshot", extension, &image_bytes)
}

/// Write an image into the vision pipeline's host-temp directory and return
/// its path. Never the read-mostly vault package.
fn owned_capture(name: &str) -> bool {
    let Some((prefix, tail)) = name.split_once('-') else {
        return false;
    };
    let Some((id, ext)) = tail.split_once('.') else {
        return false;
    };
    matches!(prefix, "screen" | "snapshot" | "computer")
        && matches!(ext, "png" | "jpg" | "gif" | "webp" | "bmp")
        && id.len() == 32
        && id.bytes().all(|b| b.is_ascii_hexdigit())
}

#[test]
fn only_generated_capture_names_are_recoverable() {
    assert!(owned_capture(
        "computer-0123456789abcdef0123456789abcdef.png"
    ));
    assert!(!owned_capture("computer-notes.png"));
    assert!(!owned_capture(
        "screen-0123456789abcdef0123456789abcdef.png.txt"
    ));
    assert!(!owned_capture(
        "personal-0123456789abcdef0123456789abcdef.jpg"
    ));
}

pub(crate) fn write_vision_artifact(
    prefix: &str,
    extension: &str,
    image_bytes: &[u8],
) -> Result<String, String> {
    use std::io::Write;
    if image_bytes.len() > MAX_SNAPSHOT {
        return Err("Image exceeds 20 MiB".into());
    }
    let valid = match extension {
        "png" => image_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" => image_bytes.starts_with(&[255, 216, 255]),
        "gif" => image_bytes.starts_with(b"GIF87a") || image_bytes.starts_with(b"GIF89a"),
        "webp" => image_bytes.starts_with(b"RIFF") && image_bytes.get(8..12) == Some(b"WEBP"),
        "bmp" => image_bytes.starts_with(b"BM"),
        _ => false,
    };
    if !valid {
        return Err("Capture format and image bytes disagree".into());
    }
    let dir = std::env::temp_dir().join("unoone-vision");
    crate::local_install::checked_path(&dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create snapshot dir: {e}"))?;
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.take(256).flatten() {
            if !owned_capture(&entry.file_name().to_string_lossy()) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_file()
                && meta
                    .modified()
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age.as_secs() > 3600)
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let filename = format!("{prefix}-{}.{extension}", uuid::Uuid::new_v4().simple());
    if !owned_capture(&filename) {
        return Err("Invalid capture name".into());
    }
    let path = dir.join(filename);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("Cannot create snapshot: {e}"))?;
    if let Err(e) = file.write_all(image_bytes).and_then(|_| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(format!("Cannot write snapshot: {e}"));
    }
    Ok(path.to_string_lossy().to_string())
}

/// Capture the main window's on-screen region as a PNG into the vision
/// pipeline and return its path, ready for `describe_image`/`perform_ocr`.
/// Live-caught 2026-09-12 (defect #20): the Screen Reader Description assist
/// could only describe camera snapshots — a blind user had no way to ask
/// "what is on my screen right now?". This captures what the app is actually
/// showing and feeds the same describe-and-speak path.
///
/// Live-caught 2026-09-13 (defect #23): this was a SYNC command, and Tauri v2
/// runs non-async commands on the MAIN/UI thread — the GDI capture blocked
/// the UI thread right before the immediately-following `describe_image` IPC
/// request, which was then silently dropped (the describe promise never
/// settled, the button wedged on "Running vision model…" forever; 4-for-4
/// reproducible, while a direct invoke seconds later always worked). Async +
/// spawn_blocking moves the capture fully off the UI thread.
#[tauri::command]
pub async fn capture_screen_snapshot(app: tauri::AppHandle) -> Result<String, String> {
    capture_artifact(&app.clone(), move || {
        let png_bytes = crate::browser::capture_window_png(&app, "main")?;
        write_vision_artifact("screen", "png", &png_bytes)
    })
    .await
}

/// Blocking camera-device enumeration via PowerShell Get-PnpDevice. Used by
/// the capability profile's vision probe (camera capture itself is WebView-side
/// getUserMedia — there is no backend camera command).
pub(crate) fn enumerate_camera_devices() -> Result<Vec<CameraDevice>, String> {
    let mut devices = Vec::new();
    if cfg!(target_os = "windows") {
        let output = crate::console_child::hide_console(&mut std::process::Command::new("powershell"))
            .args([
                "-NoProfile",
                "-Command",
                "Get-PnpDevice -PresentOnly | Where-Object { $_.Class -in @('Camera','Image') } | Select-Object FriendlyName,InstanceId,Status | ConvertTo-Json -Compress",
            ])
            .output()
            .map_err(|error| format!("Camera enumeration failed: {error}"))?;
        if output.status.success() {
            let value: serde_json::Value =
                serde_json::from_slice(&output.stdout).unwrap_or(serde_json::Value::Array(vec![]));
            let rows = match value {
                serde_json::Value::Array(rows) => rows,
                serde_json::Value::Object(_) => vec![value],
                _ => Vec::new(),
            };
            for row in rows {
                devices.push(CameraDevice {
                    name: row
                        .get("FriendlyName")
                        .and_then(|value| value.as_str())
                        .unwrap_or("Unnamed camera")
                        .to_string(),
                    device_id: row
                        .get("InstanceId")
                        .and_then(|value| value.as_str())
                        .unwrap_or("")
                        .to_string(),
                    status: row
                        .get("Status")
                        .and_then(|value| value.as_str())
                        .unwrap_or("Unknown")
                        .to_string(),
                });
            }
        }
    }
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Defect #19: a captured camera frame (data URL) must land on disk as a
    /// decodable image the vision pipeline can read, with an extension that
    /// matches its MIME type.
    #[tokio::test]
    async fn save_vision_snapshot_persists_a_readable_jpeg() {
        // 1x1 red JPEG (smallest valid baseline JPEG).
        let jpeg: &[u8] = &[
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00,
            0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9,
        ];
        let mut data_url = String::from("data:image/jpeg;base64,");
        data_url.push_str(&base64::engine::general_purpose::STANDARD.encode(jpeg));

        let path = save_snapshot(data_url).expect("snapshot save");
        let saved = PathBuf::from(&path);
        assert!(saved.exists(), "snapshot file must exist at {path}");
        assert_eq!(saved.extension().and_then(|e| e.to_str()), Some("jpg"));
        assert!(
            saved.starts_with(std::env::temp_dir().join("unoone-vision")),
            "snapshots must stay in the host temp area, not the vault"
        );
        assert_eq!(std::fs::read(&saved).expect("read back"), jpeg);
        std::fs::remove_file(&saved).ok();
    }

    #[tokio::test]
    async fn save_vision_snapshot_rejects_non_image_and_garbage() {
        assert!(save_snapshot("not a data url".to_string()).is_err());
        assert!(save_snapshot("data:image/png;base64,!!!not-base64!!!".to_string()).is_err());
    }

    /// Defect #20: the screen-reader describe path must persist its capture as
    /// a PNG artifact in the same host-temp vision directory, and must never
    /// accept an empty payload.
    #[test]
    fn write_vision_artifact_persists_screen_png_and_rejects_empty() {
        let png: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
        ];
        let path = write_vision_artifact("screen", "png", png).expect("artifact save");
        let saved = PathBuf::from(&path);
        assert!(saved.exists(), "screen capture must exist at {path}");
        assert_eq!(saved.extension().and_then(|e| e.to_str()), Some("png"));
        assert!(
            saved.starts_with(std::env::temp_dir().join("unoone-vision")),
            "screen captures must stay in the host temp area, not the vault"
        );
        assert!(
            saved
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("screen-"))
                .unwrap_or(false),
            "screen captures must be distinguishable from camera snapshots"
        );
        assert_eq!(std::fs::read(&saved).expect("read back"), png);
        std::fs::remove_file(&saved).ok();

        assert!(write_vision_artifact("screen", "png", &[]).is_err());
    }

    /// 2026-09-14 phone-parity blind aid: the scene_summary mode must be a
    /// short spoken-style prompt (small token budget so it fits the ~280-char
    /// spoken excerpt), while the default stays the original detailed
    /// description.
    #[test]
    fn describe_prompt_for_scene_summary_is_short_and_spoken_style() {
        let scene = describe_prompt_for("scene_summary");
        assert_eq!(scene.user_prompt, "What is in front of me right now?");
        // Defect #44: the cap must cover reasoning_content (~550 tokens on the
        // live drive) plus the spoken answer, or `content` comes back empty.
        // Speakable length is enforced by the prompt's word limit, not here.
        assert!(
            scene.max_tokens >= 1024,
            "scene summary budget must cover reasoning plus the answer"
        );
        assert!(
            scene.temperature < 0.7,
            "narration should be consistent, not creative"
        );
        assert!(
            !scene.system_prompt.contains("AI") || scene.system_prompt.contains("never mention"),
            "the narration voice must not introduce itself as an AI"
        );

        // Any other mode — including explicit "detailed" and typos — keeps the
        // long detailed prompt.
        for mode in ["detailed", "", "unknown"] {
            let detailed = describe_prompt_for(mode);
            assert_eq!(
                detailed.user_prompt,
                "Describe this image in detail for a visually impaired person."
            );
            assert!(detailed.max_tokens >= 2048);
            assert!(detailed.temperature > 0.5);
            assert_ne!(detailed.system_prompt, scene.system_prompt);
        }
    }
}
