//! Main-only explicit public text downloads. The remote view never chooses a
//! path, authorizes the request or supplies cookies, headers or file bytes.
#[path = "download09/policy.rs"]
mod policy;
use super::{target, BrowserStateHolder, Pin};
use crate::DesktopVaultState;
use policy::LIMIT;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Mutex},
    time::{Duration, Instant},
};
use tauri::Manager;

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Review { url: String, name: Option<String> },
    Start { id: String },
    Cancel { id: String },
    Progress { id: String },
}
#[derive(Clone)]
struct Offer {
    id: String,
    url: String,
    path: PathBuf,
    pin: Pin,
    epoch: u64,
    created: Instant,
}
struct Job {
    offer: Offer,
    running: bool,
    cancelled: bool,
    received: usize,
    total: Option<u64>,
}
static SLOT: Mutex<Option<Job>> = Mutex::new(None);
const CANCEL: &str = "Cancelled or expired. Review again.";
const GRANT: &str = "Set an explicit local workspace folder in Settings and review again.";
const BUSY: &str = "Another download is finishing.";
const INVALID: &str =
    "Use a direct public HTTPS text, CSV, TSV, Markdown or JSON URL without credentials, port, query or fragment.";

pub(super) fn invalidate() {
    if let Ok(mut slot) = SLOT.lock() {
        *slot = None
    }
}
fn with_job<T>(
    id: &str,
    f: impl FnOnce(&mut Job) -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let mut slot = SLOT.lock().map_err(|_| CANCEL)?;
    f(slot
        .as_mut()
        .filter(|job| job.offer.id == id && !job.cancelled)
        .ok_or(CANCEL)?)
}
fn destination(app: &tauri::AppHandle, id: &str) -> Result<PathBuf, &'static str> {
    let info = crate::harness_bridge::agent_workspace_info().map_err(|_| GRANT)?;
    let root = info.user_granted.ok_or(GRANT)?;
    if root != info.effective_root
        || !matches!(
            root.as_bytes(),
            [b'A'..=b'Z' | b'a'..=b'z', b':', b'\\', ..]
        )
        || root
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err(GRANT);
    }
    #[cfg(windows)]
    {
        let drive = [u16::from(root.as_bytes()[0]), 58, 92, 0];
        // SAFETY: the validated ASCII drive specifier above is NUL-terminated.
        let ty = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(drive.as_ptr()) };
        if !matches!(ty, 2 | 3) {
            return Err(GRANT);
        } // removable or fixed, never mapped network drives
    }
    let folders = crate::harness_bridge::granted_folders_with_approval(None).map_err(|_| GRANT)?;
    let fence = folders.primary();
    let vault = app
        .state::<DesktopVaultState>()
        .vault_root
        .lock()
        .map_err(|_| GRANT)?
        .clone();
    if vault.is_empty()
        || fence.root().parent().is_none()
        || fence
            .root()
            .starts_with(std::fs::canonicalize(vault).map_err(|_| GRANT)?)
    {
        return Err(GRANT);
    }
    let canonical = fence.root().to_str().ok_or(GRANT)?;
    if canonical.strip_prefix(r"\\?\").unwrap_or(canonical) != root
        || fence.max_write_bytes() < LIMIT
        || fence.max_read_bytes() < LIMIT
    {
        return Err(GRANT);
    }
    let leaf = format!("UnoOne-{id}.txt");
    let path = fence.root().join(&leaf);
    let (route, relative) = folders.try_route_absolute(&path).ok_or(GRANT)?;
    if route.root() != fence.root()
        || relative != PathBuf::from(leaf)
        || !matches!(path.try_exists(), Ok(false))
    {
        return Err(GRANT);
    }
    Ok(path)
}
fn current(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    offer: &Offer,
) -> Result<(), &'static str> {
    if app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst)
        != offer.epoch
        || target(app, state, offer.pin).is_err()
    {
        return Err(CANCEL);
    }
    with_job(&offer.id, |_| Ok(()))
}
async fn fetch(o: &Offer) -> Result<Vec<u8>, &'static str> {
    let host = policy::source(&o.url).ok_or(INVALID)?;
    crate::browser::validate_navigation_url(&o.url).map_err(|_| INVALID)?;
    let url = reqwest::Url::parse(&o.url).map_err(|_| INVALID)?;
    if url.domain() != Some(host) || url.as_str() != o.url {
        return Err(INVALID);
    }
    let refused = "No public IPv4 destination available.";
    let mut addresses = tokio::net::lookup_host((host, 443))
        .await
        .map_err(|_| refused)?
        .filter(|a| a.is_ipv4());
    let addr = addresses
        .next()
        .filter(|a| policy::public(a.ip()))
        .ok_or(refused)?;
    if addresses.any(|a| !policy::public(a.ip())) {
        return Err(refused);
    }
    // A fresh client with a pinned address prevents a second DNS lookup at connect.
    let network = "HTTPS request failed or timed out.";
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .resolve(host, addr)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .no_gzip()
        .no_deflate()
        .no_brotli()
        .no_zstd()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|_| network)?;
    with_job(&o.id, |_| Ok(()))?;
    let mut response = client
        .get(url)
        .header("Accept", policy::media(&o.url).ok_or(INVALID)?)
        .header("Accept-Encoding", "identity")
        .send()
        .await
        .map_err(|_| network)?;
    if response.status() != reqwest::StatusCode::OK || response.remote_addr() != Some(addr) {
        return Err("Only direct HTTP 200 responses are accepted; no redirects.");
    }
    if response.headers().contains_key("content-encoding")
        || !response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| policy::compatible(&o.url, s))
    {
        return Err("Expected an uncompressed UTF-8 text export matching this URL.");
    }
    let total = response.content_length();
    if total.is_some_and(|n| n > LIMIT as u64) {
        return Err("File exceeds 2 MiB");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| network)? {
        policy::push(&mut bytes, &chunk)?;
        with_job(&o.id, |job| {
            job.received = bytes.len();
            job.total = total;
            Ok(())
        })?;
    }
    if !policy::valid(&bytes, total) {
        return Err("Expected a complete nonempty UTF-8 text file.");
    }
    Ok(bytes)
}
async fn transfer(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    o: &Offer,
) -> Result<Value, &'static str> {
    if destination(app, &o.id)? != o.path {
        return Err(GRANT);
    }
    current(app, state, o)?;
    let request = tokio::time::timeout(Duration::from_secs(30), fetch(o));
    tokio::pin!(request);
    let bytes = loop {
        tokio::select! {
            result=&mut request=>break result.map_err(|_|"Timed out.")??,
            _=tokio::time::sleep(Duration::from_millis(125))=>current(app,state,o)?,
        }
    };
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let _selection = state.selection.try_read().map_err(|_| CANCEL)?;
    current(app, state, o)?;
    // Pin the parent against deletion on Windows; re-read grants and authority
    // immediately before the short non-cancellable exclusive-create commit.
    #[cfg(windows)]
    let _parent = {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x02000000)
            .open(o.path.parent().ok_or(GRANT)?)
            .map_err(|_| GRANT)?
    };
    if destination(app, &o.id)? != o.path {
        return Err(GRANT);
    }
    let vault = app.state::<DesktopVaultState>();
    let authority = vault
        .vault
        .try_lock()
        .map_err(|_| "Vault busy; review again.")?;
    with_job(&o.id, |_| {
        if authority.is_none()
            || vault.lock_epoch.load(Ordering::SeqCst) != o.epoch
            || state.lifecycle.check(o.pin.generation).is_err()
        {
            return Err(CANCEL);
        }
        policy::save(&o.path, &bytes)?;
        Ok(json!({"id":o.id,"bytes":bytes.len(),"sha256":sha256}))
    })
}
pub(super) async fn handle(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pin: Pin,
    request: Request,
) -> Result<Value, &'static str> {
    // Cleanup can arrive after the main window has been minimized or hidden.
    // Permit only revocation of the matching offer without a live visible view.
    if !matches!(&request, Request::Cancel { .. }) {
        target(app, state, pin).map_err(|_| CANCEL)?;
        let main = app.get_webview_window("main").ok_or(CANCEL)?;
        if !matches!(main.is_visible(), Ok(true)) || !matches!(main.is_minimized(), Ok(false)) {
            return Err(CANCEL);
        }
    }
    match request {
        Request::Review { url, name } => {
            policy::source(&url).ok_or(INVALID)?;
            let nonce = uuid::Uuid::new_v4();
            let id =
                match name {
                    Some(s) if policy::alias(&s) => format!("{s}-{nonce}"),
                    None => nonce.to_string(),
                    _ => return Err(
                        "Choose a short file label with letters, digits, hyphens or underscores.",
                    ),
                };
            let path = destination(app, &id)?;
            let offer = Offer {
                id,
                url,
                path,
                pin,
                created: Instant::now(),
                epoch: app
                    .state::<DesktopVaultState>()
                    .lock_epoch
                    .load(Ordering::SeqCst),
            };
            let reply = json!({"id":offer.id,"url":offer.url,"path":offer.path});
            let mut slot = SLOT.lock().map_err(|_| BUSY)?;
            if slot.as_ref().is_some_and(|job| job.running) {
                return Err(BUSY);
            }
            state.lifecycle.check(pin.generation).map_err(|_| CANCEL)?;
            *slot = Some(Job {
                offer,
                running: false,
                cancelled: false,
                received: 0,
                total: None,
            });
            Ok(reply)
        }
        Request::Progress { id } => with_job(&id, |job| {
            Ok(json!({"received":job.received,"total":job.total}))
        }),
        Request::Cancel { id } => with_job(&id, |job| {
            if job.offer.pin.tab != pin.tab || job.offer.pin.generation != pin.generation {
                return Err(CANCEL);
            }
            job.cancelled = true;
            Ok(json!(true))
        }),
        Request::Start { id } => {
            let offer = with_job(&id, |job| {
                let o = &job.offer;
                if job.running
                    || o.pin.tab != pin.tab
                    || o.pin.generation != pin.generation
                    || o.created.elapsed() > Duration::from_secs(60)
                {
                    return Err(CANCEL);
                }
                job.running = true;
                Ok(o.clone())
            })?;
            let result = transfer(app, state, &offer).await;
            if let Ok(mut slot) = SLOT.lock() {
                if slot.as_ref().is_some_and(|j| j.offer.id == id) {
                    *slot = None
                }
            }
            result
        }
    }
}
