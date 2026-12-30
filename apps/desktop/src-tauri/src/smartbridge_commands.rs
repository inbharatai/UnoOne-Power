//! Main window only. The webview can select a provider, never pass or read a key.
use super::{smartbridge_store as store, smartbridge_transport as wire, DesktopVaultState};
use serde::Serialize;
use std::sync::atomic::Ordering;
use tauri::Manager;
#[tauri::command]
pub async fn smartbridge_settings(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
    request: store::Request,
    expected_snapshot: Option<String>,
    review_ticket: Option<String>,
) -> Result<store::View, String> {
    if let Some(ticket) = review_ticket.as_deref() {
        if !matches!(&request, store::Request::UseInChat { acknowledge_uncertain: true, .. })
            || ticket.len() != 64 || !ticket.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("SB_REVIEW_CHANGED".into());
        }
    }
    if window.label() != "main" || !cfg!(feature = "smartbridge") {
        return Err("SmartBridge unavailable".into());
    }
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    let shared = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let check = || {
            if epoch
                == app
                    .state::<DesktopVaultState>()
                    .lock_epoch
                    .load(Ordering::SeqCst)
            {
                Ok(())
            } else {
                Err("Vault session changed".to_owned())
            }
        };
        check()?;
        let mut reply = match request {
            store::Request::Connect { provider, model } => {
                store::validate_connection(provider, model.as_deref())?;
                let current = store::settings_checked(
                    &shared,
                    store::Request::View,
                    epoch,
                    expected_snapshot.as_deref(),
                    check,
                )?;
                let mut value = native_key(provider)?;
                let outcome = store::provision(
                    &shared,
                    &current,
                    provider,
                    model.as_deref(),
                    &mut value,
                    check,
                );
                unoone_vault_core::crypto::secure_zero(&mut value);
                outcome?
            }
            store::Request::ManualUnpriced {
                authorized: true, ..
            } => return Err("Refresh providers before enabling Chat".into()),
            store::Request::UseInChat {
                mode,
                provider,
                model,
                listing_id,
                acknowledge_uncertain,
                auto_handoff,
                tool_support,
            } => {
                let scope = expected_snapshot
                    .as_deref()
                    .ok_or("Refresh provider settings")?;
                let selected = store::Request::UseInChat {
                    mode,
                    provider,
                    model: model.clone(),
                    listing_id: listing_id.clone(),
                    acknowledge_uncertain,
                    auto_handoff,
                    tool_support,
                };
                let enabled =
                    store::settings_checked_with_ticket(&shared, selected, epoch, Some(scope), review_ticket.as_deref(), || {
                        check()?;
                        if !listed_now(scope, provider, &listing_id, &model) {
                            return Err(
                                "Model listing changed or expired. Refresh before selection."
                                    .into(),
                            );
                        }
                        Ok(())
                    })?;
                if let Ok(mut cache) = LISTED.lock() {
                    if let Some((id, _, rows, token, models, images)) = cache.get_mut(&provider) {
                        if id.as_str() == scope && token.as_str() == listing_id.as_str() {
                            *id = listing_scope(&enabled.vault_id, epoch, enabled.revision);
                            rows.retain(|(key, _)| key == &model);
                            models.clear();
                            images.retain(|key|key==&model);
                        }
                    }
                }
                enabled
            }
            other => {
                store::settings_checked(&shared, other, epoch, expected_snapshot.as_deref(), check)?
            }
        };
        check()?;
        reply.setup_snapshot = Some(store::setup_snapshot(
            &reply.vault_id,
            epoch,
            reply.revision,
        ));
        Ok(reply)
    })
    .await
    .map_err(|_| "Settings worker unavailable".to_owned())?
}

#[derive(Serialize)]
pub struct Discovery {
    pub provider: store::Provider,
    pub reachable: bool,
    pub models: Vec<String>,
    pub declared_text: Vec<String>,
    pub provisioned: Vec<String>,
    pub declared_tools: Vec<String>,
    pub image_output: Vec<String>,
    pub partial: bool,
    pub setup_snapshot: String,
    pub local_tags: bool,
    pub listing_id: String,
}

/// The button performs a real read-only provider model-list request. It never
/// sends a prompt, memory, skills, files or tool results and never spends a
/// model-inference token.
#[tauri::command]
pub async fn smartbridge_discover(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
    provider: store::Provider,
    expected_snapshot: String,
) -> Result<Discovery, String> {
    use store::Provider::Ollama;
    if !provider.chat_cloud() && provider != Ollama {
        return Err("Provider unavailable in setup".into());
    }
    if window.label() != "main" || !cfg!(feature = "smartbridge") {
        return Err("SmartBridge unavailable".into());
    }
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    let shared = state.vault.clone();
    // A new attempt invalidates the previous list even if refresh fails.
    let listing_id = uuid::Uuid::new_v4().to_string();
    LISTED.lock().map_err(|_| "Listing unavailable")?.insert(
        provider,
        (
            expected_snapshot.clone(),
            std::time::Instant::now(),
            Vec::new(),
            listing_id.clone(),
            Vec::new(), Vec::new(),
        ),
    );
    let (owner, revision, mut secret) = tauri::async_runtime::spawn_blocking(move || {
        if epoch
            != app
                .state::<DesktopVaultState>()
                .lock_epoch
                .load(Ordering::SeqCst)
        {
            return Err("Vault session changed".to_owned());
        }
        store::discovery_input(&shared, provider, epoch as u64, &expected_snapshot)
    })
    .await
    .map_err(|_| "Provider check worker unavailable".to_owned())??;

    if state.lock_epoch.load(Ordering::SeqCst) != epoch {
        if let Some(bytes) = secret.as_mut() {
            unoone_vault_core::crypto::secure_zero(bytes);
        }
        return Err("Vault changed before provider check".into());
    }
    let result = wire::discover_models(provider.target(), secret.as_deref()).await;
    if let Some(bytes) = secret.as_mut() {
        unoone_vault_core::crypto::secure_zero(bytes);
    }
    if epoch != state.lock_epoch.load(Ordering::SeqCst) {
        return Err("Vault locked or changed during provider check".into());
    }
    let (page, reported) = result.map_err(|error| match error {
        wire::Error::Http(401 | 403) => "Provider rejected the saved key".to_owned(),
        wire::Error::Http(429) => {
            "Provider rate-limited model discovery; try again later".to_owned()
        }
        wire::Error::Timeout => "Provider model discovery timed out".to_owned(),
        wire::Error::UnsafeDns => {
            "Provider endpoint did not resolve to a safe public address".to_owned()
        }
        wire::Error::Network => "Could not reach the selected provider".to_owned(),
        wire::Error::Protocol | wire::Error::ProtocolStage(_) | wire::Error::TooLarge => {
            "Provider returned an unsupported model-list response".to_owned()
        }
        wire::Error::Denied | wire::Error::IsolationRequired => {
            "Provider check was not authorized".to_owned()
        }
        wire::Error::InvalidInput => "Provider configuration is invalid".to_owned(),
        wire::Error::Busy => "Provider check is busy; retry shortly".to_owned(),
        wire::Error::Cancelled => "Provider check was cancelled".to_owned(),
        wire::Error::Http(_) => "Provider returned an error while listing models".to_owned(),
    })?;
    let latest = store::settings(&state.vault, store::Request::View)?;
    if latest.vault_id != owner
        || latest.revision != revision
        || state.lock_epoch.load(Ordering::SeqCst) != epoch
    {
        return Err("Provider key or Vault changed during provider check".into());
    }
    let wire::ModelList {
        ids: models,
        declared_text,
        provisioned, declared_tools, image_output,
        partial,
    } = page;
    let scope = listing_scope(&owner, epoch as u64, revision);
    {
        let mut cache = LISTED.lock().map_err(|_| "Listing unavailable")?;
        let entry = cache.get_mut(&provider).ok_or("Listing changed")?;
        if entry.0 != scope || entry.3 != listing_id {
            return Err("Listing changed".into());
        }
        entry.1 = std::time::Instant::now();
        entry.2 = reported;
        entry.4 = models.clone();
        entry.5 = image_output.clone();
    }
    Ok(Discovery {
        provider,
        reachable: true,
        models,
        declared_text,
        provisioned, declared_tools, image_output,
        partial,
        setup_snapshot: store::setup_snapshot(&owner, epoch as u64, revision),
        local_tags: provider == Ollama,
        listing_id,
    })
}
#[cfg(not(windows))]
fn native_key(_: store::Provider) -> Result<Vec<u8>, String> {
    Err("Use the Windows native dialog".into())
}
// Windows generic prompt, not Windows sign-in. No OS persistence, existing credentials
// or IPC payloads. The user must explicitly initiate each enrollment/rotation.
#[cfg(windows)]
fn native_key(provider: store::Provider) -> Result<Vec<u8>, String> {
    use std::ptr::null_mut;
    #[repr(C)]
    struct Info {
        size: u32,
        parent: *mut std::ffi::c_void,
        message: *const u16,
        caption: *const u16,
        banner: *mut std::ffi::c_void,
    }
    #[link(name = "credui")]
    extern "system" {
        fn CredUIPromptForCredentialsW(
            info: *const Info,
            target: *const u16,
            reserved: *mut std::ffi::c_void,
            error: u32,
            user: *mut u16,
            user_max: u32,
            password: *mut u16,
            password_max: u32,
            save: *mut i32,
            flags: u32,
        ) -> u32;
    }
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let caption = wide("UnoOne Power - local encrypted provider setup");
    let message=wide(&format!("{} API key only in the password field. Never enter a Windows password. Stored in your unlocked UnoOne Vault. This does not enable inference.",provider.id()));
    let target = wide(&format!("UnoOne-Power-{}", provider.id()));
    let info = Info {
        size: std::mem::size_of::<Info>() as u32,
        parent: null_mut(),
        message: message.as_ptr(),
        caption: caption.as_ptr(),
        banner: null_mut(),
    };
    let mut user = [0u16; 514];
    let label = wide(provider.id());
    user[..label.len()].copy_from_slice(&label);
    let mut input = [0u16; 257];
    let mut save = 0i32;
    // GENERIC_CREDENTIALS | ALWAYS_SHOW_UI | DO_NOT_PERSIST | EXCLUDE_CERTIFICATES
    // SAFETY: all input strings are NUL terminated and output spans live for the synchronous call.
    let status = unsafe {
        CredUIPromptForCredentialsW(
            &info,
            target.as_ptr(),
            null_mut(),
            0,
            user.as_mut_ptr(),
            user.len() as u32,
            input.as_mut_ptr(),
            input.len() as u32,
            &mut save,
            0x40000 | 0x80 | 0x02 | 0x08,
        )
    };
    let n = input.iter().position(|x| *x == 0).unwrap_or(257);
    let out = if status == 0
        && (8..256).contains(&n)
        && input[..n].iter().all(|v| (33..=126).contains(v))
        && user.starts_with(&label)
    {
        Ok(input[..n].iter().map(|x| *x as u8).collect())
    } else {
        Err("Cancelled or unsupported key; nothing saved".to_owned())
    };
    for x in input.iter_mut().chain(user.iter_mut()) {
        unsafe { std::ptr::write_volatile(x, 0) }
    }
    out
}

// Transient decision only. The Vault and existing permission/plan checks remain
// authoritative. An approval cannot authorize a different model, payload or task.
use std::sync::{mpsc, LazyLock, Mutex};
// Short-lived public model facts only. This is not a grant or a billing limit.
type Listed = (
    String,
    std::time::Instant,
    Vec<(String, wire::ModelCaps)>,
    String,
    Vec<String>,
    Vec<String>,
);
static LISTED: LazyLock<Mutex<std::collections::BTreeMap<store::Provider, Listed>>> =
    LazyLock::new(|| Mutex::new(std::collections::BTreeMap::new()));
fn listing_scope(owner: &str, epoch: u64, revision: u64) -> String {
    store::setup_snapshot(owner, epoch, revision)
}
fn listed_now(scope: &str, provider: store::Provider, listing: &str, model: &str) -> bool {
    provider.chat_cloud()
        && LISTED.lock().ok().is_some_and(|cache| {
            cache
                .get(&provider)
                .is_some_and(|(id, at, _, token, models, _)| {
                    id == scope
                        && token == listing
                        && at.elapsed().as_secs() < 300
                        && models.iter().any(|m| m == model)
                })
        })
}
pub(crate) fn selected_image_model(v: &store::View, epoch: u64) -> bool {
    if v.provider != store::Provider::Openrouter {return false;}
    let scope=listing_scope(&v.vault_id,epoch,v.revision);
    let listed=LISTED.lock().ok().and_then(|cache| {
        let (id, at, _, _, _, images)=cache.get(&v.provider)?;
        (id==&scope && at.elapsed().as_secs()<300 && images.contains(&v.model)).then_some(())
    }).is_some();
    // Retain compatibility with existing reviewed image selections after a
    // restart. This is a routing hint only. Never substitute a different ID.
    listed || v.model.to_ascii_lowercase().split(['/', ':', '-', '_']).any(|s|s=="image")
}

pub(crate) fn listed_caps(
    owner: &str,
    epoch: u64,
    revision: u64,
    provider: store::Provider,
    model: &str,
) -> wire::ModelCaps {
    let scope = listing_scope(owner, epoch, revision);
    LISTED
        .lock()
        .ok()
        .and_then(|m| {
            let (id, at, rows, _, _, _) = m.get(&provider)?;
            if *id != scope || at.elapsed().as_secs() >= 300 {
                return None;
            }
            rows.iter().find(|(k, _)| k == model).map(|(_, caps)| *caps)
        })
        .unwrap_or_default()
}
#[tauri::command]
pub async fn smartbridge_image_models(
    window: tauri::WebviewWindow,
) -> Result<Vec<String>, String> {
    if window.label() != "main" || !cfg!(feature = "smartbridge") {
        return Err("SmartBridge unavailable".into());
    }
    wire::discover_image_models(None)
        .await
        .map_err(|_| "Could not load OpenRouter image models".to_owned())
}

#[cfg(feature="smartbridge")]
pub(crate) async fn generate_image_to_workspace(
    app:&tauri::AppHandle,
    shared: store::Shared,
    epoch: u64,
    expected:&store::View,
    cancel:&inbharat_harness_core::CancellationToken,
    desktop:bool,
    model: String,
    prompt: String,
    aspect_ratio: Option<String>,
    resolution: Option<String>,
    n: Option<u8>,
    filename: Option<String>,
) -> Result<serde_json::Value, String> {
    let view = expected;
    let state=app.state::<DesktopVaultState>();
    if model != view.model { return Err("Select the image model in Providers first. Nothing sent.".into()); }
    let live=|| !cancel.is_cancelled() && state.is_unlocked_mirror()
        && state.lock_epoch.load(Ordering::SeqCst)==epoch;
    if !live() || !store::manual_image_scope(view) || store::prohibits_remote(&prompt) {
        return Err("Check OpenRouter authorization and outstanding usage. Image generation cannot enforce a text output token limit. Nothing sent.".into());
    }
    let n=n.unwrap_or(1);
    let body=wire::image_body(&model,&prompt,aspect_ratio.as_deref(),resolution.as_deref(),n)
        .map_err(|_|"Check the image parameters and the 8192-byte prompt limit. Nothing sent.")?;
    let payload=serde_json::to_string(&body).map_err(|_|"Image request unavailable")?;
    if payload.len()>view.manual_input_bytes_limit as usize {return Err("Image request exceeds the approved byte limit. Nothing sent.".into());}
    let root=crate::harness_bridge::image_root(app,desktop,true,live)?;
    let review=crate::smartbridge_engine::Preview {
        provider:"openrouter",model:model.clone(),payload:payload.clone(),maximum:None,
        reported:Default::default(),cost_unknown:true,input_bytes_limit:Some(8192),input_token_limit:None,
        output_token_limit:None,request_limit:None,requests_used:None,
        deadline:tokio::time::Instant::now()+std::time::Duration::from_secs(120)
    };
    let destination=root.to_str().ok_or("Image destination is unavailable")?;
    if !live() || ask_review(app,&review,None,Some(destination),false,false,cancel) == 0 || !live()
        || crate::harness_bridge::image_root(app,desktop,false,live)?!=root {
        return Err("Image request cancelled or destination changed. Nothing sent.".into());
    }
    let snapshot = store::setup_snapshot(&view.vault_id, epoch, view.revision);
    let credentials = shared.clone();
    let (_, _, mut secret) = tauri::async_runtime::spawn_blocking(move || {
        store::discovery_input(&credentials, store::Provider::Openrouter, epoch, &snapshot)
    })
    .await
    .map_err(|_| "Provider check worker unavailable".to_owned())??;
    let key = secret.as_deref().ok_or("Save the OpenRouter key first")?;
    let binding=match store::reserve_reviewed_image(&shared,view,&model,payload.as_bytes(),&prompt,live) {
        Ok(b)=>b,
        Err(e)=>{ if let Some(bytes)=secret.as_mut(){unoone_vault_core::crypto::secure_zero(bytes);}return Err(e) }
    };
    let result=tokio::select! {
        biased;
        _=async {while live(){tokio::time::sleep(std::time::Duration::from_millis(120)).await;}}=>Err(wire::Error::Cancelled),
        result=wire::generate_image(key,&model,&prompt,aspect_ratio.as_deref(),resolution.as_deref(),n)=>result,
    };
    if let Some(bytes) = secret.as_mut() {
        unoone_vault_core::crypto::secure_zero(bytes);
    }
    if let Err(err)=&result {
        binding.finish_manual_error(err)?;
    }
    let images = result.map_err(|error| match error {
        wire::Error::Http(401 | 403) => "OpenRouter rejected the saved key".to_owned(),
        wire::Error::Http(429) => "OpenRouter rate-limited image generation".to_owned(),
        wire::Error::Timeout => "Image generation timed out".to_owned(),
        wire::Error::UnsafeDns => "OpenRouter endpoint did not resolve to a safe public address".to_owned(),
        wire::Error::Network => "Could not reach OpenRouter".to_owned(),
        wire::Error::TooLarge => "Generated image exceeded the bounded response size".to_owned(),
        wire::Error::Cancelled => "Image request stopped. Check provider usage before retrying.".to_owned(),
        wire::Error::Http(400 | 422) => "OpenRouter rejected the image request. Check the selected model, prompt and image settings.".into(),
        wire::Error::Http(404) => "The selected image model or endpoint was unavailable (HTTP 404).".into(),
        wire::Error::Http(code) => format!("OpenRouter returned HTTP {code}. No file saved. Check provider usage before retrying."),
        wire::Error::ProtocolStage(stage) => format!("Image response failed validation ({stage}). No file saved. Check usage before retrying."),
        wire::Error::Protocol => "Invalid image response. No file saved. Check usage before retrying.".into(),
        _ => "Image request could not proceed. Check the review and provider attempt.".to_owned(),
    })?;
    let usage = images.first().and_then(|image| image.usage.clone());
    let count=|k:&str|usage.as_ref()?.get(k)?.as_u64();
    binding.record_manual_usage(count("prompt_tokens"), count("completion_tokens"))?;
    let current=||live() && store::settings(&shared,store::Request::View).is_ok_and(|v|
        v.revision==view.revision && v.vault_id==view.vault_id && v.mode==view.mode && v.provider==view.provider);
    if !current() || crate::harness_bridge::image_root(app,desktop,false,live)?!=root {
        return Err("Provider returned an image, but the vault, destination or provider changed. Check usage before retrying.".into());
    }
    let mut saved = Vec::new();
    for (index, image) in images.into_iter().enumerate() {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(image.b64_json.as_bytes())
            .map_err(|_| "Generated image was not valid base64".to_owned())?;
        if bytes.is_empty() || bytes.len() > 24 * 1024 * 1024 {
            return Err("Generated image size is outside the allowed bound".into());
        }
        let media_type = if image.media_type == "image/unspecified" {
            if bytes.starts_with(&[255,216,255]) { "image/jpeg" }
            else if bytes.starts_with(b"RIFF") { "image/webp" }
            else { "image/png" }
        } else { image.media_type.as_str() };
        let ext=image_extension(media_type,&bytes).ok_or("Invalid or unsupported image. Check usage before retrying.")?;
        let base = filename
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 80 && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("rc09-image-{}", uuid::Uuid::new_v4()));
        let name = if index == 0 { format!("{base}.{ext}") } else { format!("{base}-{}.{ext}", index + 1) };
        let path = root.join(&name);
        if !current() || crate::harness_bridge::image_root(app,desktop,false,live)?!=root {
            return Err("Save stopped after provider response. Check usage before retrying.".into());
        }
        create_image_file(&path,&bytes)?;
        saved.push(serde_json::json!({
            "path": path.display().to_string(),
            "bytes": bytes.len(),
            "media_type": media_type,
        }));
    }
    Ok(serde_json::json!({
        "saved": saved,
        "model": model,
        "usage": usage,
    }))
}

fn image_extension(media:&str,bytes:&[u8])->Option<&'static str>{
    match media {
        "image/png" if bytes.starts_with(b"\x89PNG\r\n\x1a\n")=>{
            let mut reader=png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?;
            let size=reader.output_buffer_size();
            if size==0 || size>96*1024*1024 {return None;}
            reader.next_frame(&mut vec![0;size]).ok()?;
            Some("png")
        }
        "image/jpeg" if bytes.len()>16 && bytes.starts_with(&[255,216,255]) && bytes.ends_with(&[255,217])=>Some("jpg"),
        "image/webp" if bytes.len()>20 && bytes.starts_with(b"RIFF") && &bytes[8..12]==b"WEBP"
            && u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize+8==bytes.len()=>Some("webp"),
        _=>None
    }
}

fn create_image_file(path:&std::path::Path,bytes:&[u8])->Result<(),String>{
    use std::io::{Read,Seek,Write};
    let mut file=std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(path)
        .map_err(|e|format!("Image creation failed at {} ({e}). No overwrite. Check usage before retrying.",path.display()))?;
    file.write_all(bytes).and_then(|_| file.sync_all()).and_then(|_|file.rewind())
        .map_err(|e|format!("Image save incomplete at {} ({e})",path.display()))?;
    let mut actual=Vec::new();
    file.take(bytes.len() as u64+1).read_to_end(&mut actual).map_err(|e|format!("Image readback failed ({e})"))?;
    if actual!=bytes{return Err("Image readback did not match the generated bytes".into());}
    Ok(())
}

#[tauri::command]
pub async fn smartbridge_generate_image(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    model: String,
    prompt: String,
    aspect_ratio: Option<String>,
    resolution: Option<String>,
    n: Option<u8>,
    consent: bool,
    filename: Option<String>,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" || !cfg!(feature = "smartbridge") {
        return Err("SmartBridge unavailable".into());
    }
    if !consent {
        return Err("Image generation needs explicit owner consent; nothing was sent.".into());
    }
    #[cfg(not(feature="smartbridge"))]
    {return Err("SmartBridge unavailable".into());}
    #[cfg(feature="smartbridge")]
    {
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    let view=store::settings(&state.vault,store::Request::View)?;
    let cancel=inbharat_harness_core::CancellationToken::new();
    generate_image_to_workspace(
        &app, state.vault.clone(), epoch, &view, &cancel, false,
        model,
        prompt,
        aspect_ratio,
        resolution,
        n,
        filename,
    )
    .await
    }
}

#[cfg(test)]
mod listing_scope_tests {
    use super::listing_scope;

    #[test]
    fn image_save_is_create_only_and_rejects_invalid_content() {
        use super::{image_extension,create_image_file,wire};
        let dir=tempfile::tempdir().unwrap();
        let path=dir.path().join("sample.png");
        let mut bytes=Vec::new();
        {
            let mut enc=png::Encoder::new(&mut bytes,1,1);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&[2,3,4]).unwrap();
        }
        assert_eq!(image_extension("image/png",&bytes),Some("png"));
        assert!(image_extension("image/png",b"not an image").is_none());
        assert!(image_extension("image/svg+xml",b"<svg/>").is_none());
        create_image_file(&path,&bytes).unwrap();
        assert!(create_image_file(&path,b"replacement").is_err());
        assert_eq!(std::fs::read(&path).unwrap(),bytes);
        assert!(wire::image_body("model","abc",None,None,1).is_ok());
        assert!(wire::image_body("model",&"x".repeat(8193),None,None,1).is_err());
    }

    #[test]
    fn focused_listing_is_exact_snapshot_provider_and_attempt() {
        use super::{listed_now, store::Provider, LISTED};
        let p = Provider::Openrouter;
        LISTED.lock().unwrap().insert(
            p,
            (
                "scope".into(),
                std::time::Instant::now(),
                vec![],
                "id".into(),
                vec!["a/b".into()], vec![],
            ),
        );
        assert!(listed_now("scope", p, "id", "a/b"));
        assert!(!listed_now("other", p, "id", "a/b"));
        assert!(!listed_now("scope", p, "stale", "a/b"));
        assert!(!listed_now("scope", p, "id", "a/c"));
        assert!(!listed_now("scope", Provider::Ollama, "id", "a/b"));
        assert!(!listed_now("scope", Provider::OllamaCloud, "id", "a/b"));
        LISTED.lock().unwrap().remove(&p);
    }
    #[test]
    fn provider_facts_are_invalidated_by_policy_or_credential_revision() {
        let before = listing_scope("vault", 9, 20);
        assert_ne!(before, listing_scope("vault", 9, 21));
        assert_ne!(before, listing_scope("vault", 10, 20));
        assert_ne!(before, listing_scope("other", 9, 20));
    }
}
static PENDING: LazyLock<Mutex<Option<(String, mpsc::SyncSender<u8>)>>> =
    LazyLock::new(|| Mutex::new(None));
#[tauri::command]
pub fn decide_cloud_once(
    window: tauri::WebviewWindow,
    id: String,
    allow: bool,
    reuse: Option<bool>,
) -> bool {
    if window.label() != "main" {
        return false;
    }
    let Ok(mut guard) = PENDING.lock() else {
        return false;
    };
    if !guard.as_ref().is_some_and(|(key, _)| key == &id) {
        return false;
    }
    let decision = if allow {
        if reuse.unwrap_or(false) { 2 } else { 1 }
    } else {
        0
    };
    guard
        .take()
        .is_some_and(|(_, tx)| tx.try_send(decision).is_ok())
}
#[cfg(feature = "smartbridge")]
pub fn ask(
    app: &tauri::AppHandle,
    preview: &crate::smartbridge_engine::Preview,
    c: &inbharat_harness_core::CancellationToken,
) -> bool {
    ask_with_local_observation(app, preview, None, c)
}

#[cfg(feature = "smartbridge")]
pub(crate) fn ask_with_local_observation(
    app: &tauri::AppHandle,
    preview: &crate::smartbridge_engine::Preview,
    local_observation: Option<&str>,
    c: &inbharat_harness_core::CancellationToken,
) -> bool {
    ask_review(app,preview,local_observation,None,false,false,c) != 0
}
#[cfg(feature="smartbridge")]
pub(crate) fn ask_text(app:&tauri::AppHandle, preview:&crate::smartbridge_engine::Preview,
    previous_exchange:bool, c:&inbharat_harness_core::CancellationToken) -> bool {
    ask_review(app,preview,None,None,previous_exchange,false,c) != 0
}
#[cfg(feature="smartbridge")]
pub(crate) fn ask_desktop(app:&tauri::AppHandle, preview:&crate::smartbridge_engine::Preview,
    c:&inbharat_harness_core::CancellationToken) -> u8 {
    ask_review(app,preview,None,None,false,true,c)
}
#[cfg(feature="smartbridge")]
fn ask_review(
    app:&tauri::AppHandle, preview:&crate::smartbridge_engine::Preview, local_observation:Option<&str>,
    image_destination:Option<&str>, previous_exchange:bool, desktop_review:bool, c:&inbharat_harness_core::CancellationToken,
)->u8{
    if !preview.cost_unknown || preview.maximum.is_some() {
        return 0;
    }
    use tauri::Emitter;
    let id = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = mpsc::sync_channel(1);
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    {
        let Ok(mut slot) = PENDING.lock() else {
            return 0;
        };
        if slot.is_some() {
            return 0;
        }
        *slot = Some((id.clone(), tx));
    }
    let live = || {
        !c.is_cancelled()
            && app
                .state::<DesktopVaultState>()
                .lock_epoch
                .load(Ordering::SeqCst)
                == epoch
            && tokio::time::Instant::now() < preview.deadline
    };
    let mut allowed = 0u8;
    if live()
        && app
            .emit_to(
                "main",
                "unoone:cloud-review",
                serde_json::json!({
                    "id":id,
                    "provider":preview.provider,
                    "model":preview.model,
                    "maximum":preview.maximum,
                    "reported_input_tokens":preview.reported.0,
                    "reported_output_tokens":preview.reported.1,
                    "cost_unknown":preview.cost_unknown,
                    "input_bytes_limit":preview.input_bytes_limit,
                    "input_token_limit":preview.input_token_limit,
                    "output_token_limit":preview.output_token_limit,
                    "provider_managed_output":preview.output_token_limit.is_none(),
                    "request_limit":preview.request_limit,
                    "requests_used":preview.requests_used,
                    "payload":preview.payload,
                    "image_destination":image_destination,
                    "previous_exchange":previous_exchange,
                    "desktop_review":desktop_review,
                    "local_observation":local_observation
                }),
            )
            .is_ok()
    {
        while live() {
            match rx.recv_timeout(std::time::Duration::from_millis(100)) {
                Ok(decision) => {
                    allowed = decision;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
    }
    if let Ok(mut slot) = PENDING.lock() {
        if slot.as_ref().is_some_and(|(key, _)| key == &id) {
            *slot = None;
        }
    }
    let _ = app.emit_to("main", "unoone:cloud-review-end", &id);
    if allowed != 0 && live() { allowed } else { 0 }
}

/// Deliberately available without the cloud feature. Imported Cloud/Hybrid
/// policies never change automatically; only the owner may return to Local.
#[tauri::command]
pub async fn choose_local_only(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<String, String> {
    crate::require_main(&window)?;
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move||{
     let state=app.state::<DesktopVaultState>();
     let view=store::settings(&state.vault,store::Request::View)?;
     if view.mode==store::Mode::Local{return Ok("Local-only mode is already selected.".to_owned())}
     if !crate::deploy::confirm("Switch this Vault to Local only? Remote routing and automatic assistance will be disabled. Existing account credentials and billing receipts are retained. No old request will be replayed.".to_owned()){return Err("Routing unchanged".to_owned())}
     store::return_to_local(&state.vault,&view,||state.lock_epoch.load(Ordering::SeqCst)==epoch)?;
     Ok("Local only selected. Submit a fresh request in Chat.".to_owned())
 }).await.map_err(|_|"Routing worker stopped".to_owned())?
}

/// Local policy review. Never dispatches a provider request or enables routing.
#[tauri::command]
pub async fn review_local_routing(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    revoke: Option<store::Provider>,
) -> Result<serde_json::Value, String> {
    crate::require_main(&window)?;
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move||{
 let state=app.state::<DesktopVaultState>();let expected=store::settings(&state.vault,store::Request::View)?;
 let current=||state.lock_epoch.load(Ordering::SeqCst)==epoch;
 if !current(){return Err("Vault changed".into())}
 if let Some(provider)=revoke{
  if !expected.connected.contains(&provider)||!crate::deploy::confirm(format!("Remove the local {} connection? This removes local authorization, not the account or its billing history. No network request is made.",provider.id())){return Err("Connection unchanged".into())}
  store::revoke_local_bound(&state.vault,&expected,provider,current)?;
 }
 let v=store::settings(&state.vault,store::Request::View)?;if !current()||v.vault_id!=expected.vault_id{return Err("Vault changed".into())}
 Ok(serde_json::json!({"mode":v.mode,"connected":v.connected}))
 }).await.map_err(|_|"Local policy check interrupted".to_string())?
}
