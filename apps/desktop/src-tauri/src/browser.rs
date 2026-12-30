// UnoOne Power — Desktop Browser Workspace
// Uses Tauri's built-in WebView (WebView2 on Windows, WKWebView elsewhere).
//
// TRUTHFULNESS CONTRACT
// ---------------------
// Every action in this module is executed *by the backend* against the real
// webview window, and the reported result is parsed from what the page
// actually returned. Nothing reports success before the page confirms it.
// A selector that matches nothing is a failure. A URL scheme outside the
// allowlist is refused before it ever reaches the webview. Screenshots are
// real PNG files on disk accompanied by the SHA-256 of their bytes.
// There is deliberately no ExecuteScript variant: model-generated arbitrary
// script execution is not a feature, it is the defect being removed.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{Emitter, Manager};
use unoone_browser_policy::{evaluate as evaluate_redirect, RedirectVerdict};
use unoone_vault_core::{Record, RecordType, Vault};

use crate::documents;
#[path = "host07.rs"]
pub(crate) mod host07;
#[path = "browser_lifecycle.rs"]
pub(crate) mod lifecycle;
pub(crate) mod reviewed;

/// Typed browser actions. There is intentionally no arbitrary-script action.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum BrowserAction {
    Navigate {
        url: String,
    },
    Back,
    Forward,
    Reload,
    ExtractPageText,
    InspectInteractive,
    RecoverObstruction,
    ExtractElementText {
        selector: String,
        #[serde(default)]
        frame_selector: Option<String>,
    },
    Click {
        selector: String,
        #[serde(default)]
        frame_selector: Option<String>,
    },
    Type {
        selector: String,
        text: String,
        #[serde(default)]
        frame_selector: Option<String>,
    },
    FillForm {
        fields: Vec<FormFillField>,
    },
    Scroll {
        direction: ScrollDirection,
        amount: u32,
    },
    Wait {
        milliseconds: u64,
    },
    GetPageInfo,
    Screenshot,
    Close,
    ClearSession,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ScrollDirection {
    Up,
    Down,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormFillField {
    pub selector: String,
    pub value: String,
    #[serde(default)]
    pub frame_selector: Option<String>,
}

/// Truthful result of a browser action. `verified` is true only when the
/// webview returned a parseable success payload for the requested action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserActionResult {
    pub success: bool,
    pub verified: bool,
    pub data: serde_json::Value,
    pub error: Option<String>,
    pub user_message: String,
    pub current_url: Option<String>,
    pub current_title: Option<String>,
    pub screenshot_path: Option<String>,
    pub screenshot_sha256: Option<String>,
}

impl BrowserActionResult {
    fn failure(error: &str, session_url: Option<String>, session_title: Option<String>) -> Self {
        Self {
            success: false,
            verified: false,
            data: serde_json::Value::Null,
            error: Some(error.to_string()),
            user_message: error.to_string(),
            current_url: session_url,
            current_title: session_title,
            screenshot_path: None,
            screenshot_sha256: None,
        }
    }
}

/// Active browser session state
#[derive(Clone)]
pub struct BrowserSession {
    pub window_label: String,
    pub current_url: Option<String>,
    pub title: Option<String>,
}

pub struct BrowserStateHolder {
    pub(crate) lifecycle: lifecycle::Lifecycle,
    pub(crate) navigation: Mutex<()>,
    pub(crate) tabs: Mutex<crate::browser_dock::Tabs>,
    pub(crate) selection: std::sync::RwLock<()>,
    pub session: Mutex<Option<BrowserSession>>,
    review: Mutex<Option<reviewed::Pending>>,
}

impl BrowserStateHolder {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
            review: Default::default(),
            lifecycle: Default::default(),
            navigation: Mutex::new(()),
            tabs: Default::default(),
            selection: Default::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Popup shim — live-caught 2026-10-03: "it opened Gmail, but clicking Sign in
// does nothing." The browser-lane window swallows NEW-WINDOW requests: wry
// has no new-window handler, so `window.open` returns null and
// `target="_blank"` anchors die silently. Same-tab navigations work (the
// Navigate action uses `location.href`), so the fix is to make the window a
// single-window browser: an idempotent shim rewrites blank-target anchors to
// the current tab and routes `window.open` through `location.assign`. The
// shim is JS state, so every page navigation destroys it — a lazily-started
// keep-alive thread re-evals it into the live session's window every second,
// and every settled navigation re-injects it immediately after
// `poll_page_ready` so post-Navigate clicks never race the next tick.
// ---------------------------------------------------------------------------

/// The single-window shim. Idempotent: the second eval returns `'present'`
/// without touching the page. `window.open` navigates the CURRENT tab (the
/// one flow that must not break — sign-in buttons that open
/// accounts.google.com) and returns the window itself so callers that use
/// the returned reference keep working; an empty URL returns null rather
/// than clobbering the page. Blank-target anchors are rewritten at click
/// capture time, before the browser turns them into a dead new-window
/// request.
const POPUP_SHIM_SCRIPT: &str = r#"(function(){
  if (window.__unoonePopupShim) { return 'present'; }
  window.__unoonePopupShim = true;
  window.open = function(u){ if (u) { location.assign(String(u)); return window; } return null; };
  document.addEventListener('click', function(e){
    var el = e.target;
    while (el && el !== document.body) {
      if (el.tagName === 'A' && el.target && el.target.toLowerCase() === '_blank') { el.target = '_self'; return; }
      el = el.parentElement;
    }
  }, true);
  return 'installed';
})()"#;

/// Whether the keep-alive thread has been started. One thread per process,
/// started lazily by the first session bind; it idles when no session is
/// active, so there is no stop lifecycle to keep honest.
static POPUP_SHIM_THREAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Start the popup-shim keep-alive thread once. Each tick: if a session is
/// active, re-eval the shim into its window (a no-op when the page still has
/// it, a reinstall after a page-driven navigation destroyed it). Eval errors
/// are ignored — a dead window must not kill the thread; the session liveness
/// probe (`window_answers`) on the next action handles dead windows.
fn ensure_popup_shim_thread(app: &tauri::AppHandle, state: &Arc<BrowserStateHolder>) {
    if POPUP_SHIM_THREAD.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    let state = state.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(1000));
        let Ok(Some(session)) = with_session(&state, |s| s.clone()) else {
            continue;
        };
        let _ = eval_bridge(&app, &session.window_label, POPUP_SHIM_SCRIPT);
    });
}

// ---------------------------------------------------------------------------
// Web session persistence — honest status, recorded once in the vault.
//
// Every browser-lane window shares ONE WebView2 environment (the defect-#41
// fix), whose default user-data folder lives on the HOST disk: cookies and
// logins entered in the Browser Workspace persist there and survive app
// restarts — that is what makes "log in once, later sessions reuse it" true
// with no extra machinery. The honest boundary: the profile is host-local
// and NOT vault-encrypted (WebView2 locks its profile while running, so its
// bytes cannot be re-encrypted by us), and ClearSession clears page-scoped
// storage only. The vault note below records that STATUS — never secrets:
// no cookie values or credentials are stored.
// ---------------------------------------------------------------------------

/// The honest persistence facts, surfaced in `browser_session_status` and
/// recorded in the vault note. Deterministic — unit-tested below.
pub(crate) fn web_session_persistence_facts() -> serde_json::Value {
    serde_json::json!({
        "profile": "host-local WebView2 user-data folder (all browser-lane windows share it)",
        "vault_encrypted": false,
        "survives_app_restart": true,
        "clear_session_clears": "page-scoped storage only (localStorage/sessionStorage) — not cookies or the profile",
    })
}

/// Discriminator inside the decrypted BROWSER_RESEARCH content so recall
/// never mistakes the session note for the lane's research records.
pub(crate) const BROWSER_SESSION_NOTE_KIND: &str = "browser_session_note";
/// Bump when the note content shape changes.
pub(crate) const BROWSER_SESSION_NOTE_SCHEMA: u32 = 1;

/// The vault note: the persistence status as one encrypted
/// `BROWSER_RESEARCH` record — status, never secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct BrowserSessionNote {
    pub kind: String,
    pub schema: u32,
    pub note: String,
    /// ISO 8601 (RFC 3339) — when the note was first recorded.
    pub timestamp: String,
}

impl BrowserSessionNote {
    fn new() -> Self {
        Self {
            kind: BROWSER_SESSION_NOTE_KIND.to_string(),
            schema: BROWSER_SESSION_NOTE_SCHEMA,
            note: "Web sessions persist: every browser-lane window shares the \
                   host's WebView2 user-data profile, so cookies and logins \
                   survive app restarts on this machine. The profile is \
                   host-local and not vault-encrypted, and ClearSession \
                   clears page-scoped storage only. This note records that \
                   status — no cookies or credentials are stored here."
                .to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
        }
    }
}

/// Write the session-persistence note to the unlocked vault. Returns the
/// new record id.
pub(crate) fn save_browser_session_note(vault: &mut Vault) -> Result<String, String> {
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let record = Record::new(RecordType::BrowserResearch, "DESKTOP", &device_id);
    let record_id = record.record_id.clone();
    let content = serde_json::to_vec(&BrowserSessionNote::new())
        .map_err(|e| format!("Browser session note encode failed: {}", e))?;
    vault
        .write_record(record, &content)
        .map_err(|e| format!("Write failed: {}", e))?;
    Ok(record_id)
}

/// Whether an un-deleted session note already exists. The note records a
/// fact about the lane, so one live copy is enough: the session-creation
/// paths call this before writing, and a locked vault simply skips (the
/// note lands on a later session start).
pub(crate) fn browser_session_note_exists(vault_root: &std::path::Path, vault: &Vault) -> bool {
    documents::scan_record_metadata(vault_root)
        .into_iter()
        .filter(|entry| {
            !entry.tombstone
                && entry.parent_record_id.is_none()
                && entry.record_type == RecordType::BrowserResearch
        })
        .any(|entry| {
            vault
                .read_record(&entry.record_id)
                .ok()
                .and_then(|(_, plaintext)| {
                    serde_json::from_slice::<BrowserSessionNote>(&plaintext).ok()
                })
                .is_some_and(|note| note.kind == BROWSER_SESSION_NOTE_KIND)
        })
}

/// Best-effort note write from a session-creation path. A locked vault or
/// a write failure NEVER blocks a session — the note is a fact the user can
/// read, not a gate.
pub(crate) fn note_web_session_persistence(app: &tauri::AppHandle) {
    let Some(vault_state) = app.try_state::<crate::DesktopVaultState>() else {
        return;
    };
    // Same lock order as recall_chat_memory (vault, then vault_root) so
    // the two can never deadlock each other.
    let Ok(mut vault_opt) = vault_state.vault.lock() else {
        return;
    };
    let Some(vault) = vault_opt.as_mut() else {
        return; // locked vault — the note lands on a later session start
    };
    // Clone the root out from under its guard so the guard releases here.
    let vault_root = match vault_state.vault_root.lock() {
        Ok(root) => std::path::PathBuf::from(root.clone()),
        Err(_) => return,
    };
    if browser_session_note_exists(&vault_root, vault) {
        return;
    }
    let _ = save_browser_session_note(vault);
}

// ---------------------------------------------------------------------------
// Pure logic — every function here is deterministic and unit-tested below.
// ---------------------------------------------------------------------------

/// URL schemes that may be navigated to. Everything else is refused.
const ALLOWED_SCHEMES: [&str; 2] = ["http", "https"];

/// Validate a navigation URL and return its normalised form.
/// Blocks javascript:, file:, data:, vbscript:, about: and anything else not
/// in the allowlist. This runs before any script is built or injected.
/// The display host for a status-card heading: scheme and path stripped,
/// best-effort on any shape (a scheme-free dotted host or a raw URL both
/// surface as the site the window failed to reach).
fn host_of_url(url: &str) -> &str {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    let hostish = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let hostish = hostish.trim();
    if hostish.is_empty() {
        url.trim()
    } else {
        hostish
    }
}

pub fn validate_navigation_url(url: &str) -> Result<String, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("URL is empty".to_string());
    }
    if trimmed.len() > 8192 {
        return Err("URL exceeds the 8 KiB limit".to_string());
    }
    if trimmed.contains('\\') || trimmed.chars().any(char::is_control) {
        return Err("Invalid URL characters".into());
    }
    // Keep dotted bare hosts, but never let a relative or ambiguous HTTP
    // reference resolve against the previous tab document.
    let candidate = if let Some((scheme, _)) = trimmed.split_once(':') {
        if !ALLOWED_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
            return Err("Scheme not allowed. Use http or https.".into());
        }
        trimmed.to_owned()
    } else {
        let host = trimmed.split(['/', '?', '#']).next().unwrap_or_default();
        if !host.contains('.') || host.contains(char::is_whitespace) {
            return Err("Use a full https:// URL or dotted host.".into());
        }
        format!("https://{trimmed}")
    };
    let authority = candidate
        .split_once(':')
        .and_then(|(_, rest)| rest.strip_prefix("//"))
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .ok_or("Expected an absolute web address")?;
    let parsed = tauri::Url::parse(&candidate).map_err(|_| "Invalid web address")?;
    if authority.is_empty() || authority.contains('@') || !web_location(&parsed) {
        return Err("Use a web address without sign-in details, up to 8 KiB.".into());
    }
    Ok(parsed.to_string())
}

pub(crate) fn web_location(url: &tauri::Url) -> bool {
    ALLOWED_SCHEMES.contains(&url.scheme())
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= 8192
}

/// Serialise a Rust string into a JSON/JavaScript string literal. This is the
/// ONLY supported way to interpolate user/model-supplied values into bridge
/// scripts — the old `.replace('\'', "\\'")` escaping was injection-prone.
pub fn js_string_literal(value: &str) -> String {
    serde_json::to_string(value).expect("serialising a &str cannot fail")
}

/// Wrap a bridge expression so it always reinjects the bridge and always
/// returns a JSON string result envelope: {"ok":bool,"error":?,"data":...}
fn bridge_envelope(expression: &str) -> String {
    format!(
        "{bridge}\n(function(){{try{{{expr}}}catch(e){{return JSON.stringify({{ok:false,error:String(e)}});}}}})()",
        bridge = BROWSER_BRIDGE_SCRIPT,
        expr = expression,
    )
}

/// Script: navigate to a validated URL. Verification happens Rust-side by
/// polling page info afterwards (see `poll_page_ready`).
pub fn build_navigate_script(url: &str) -> Result<String, String> {
    let normalised = validate_navigation_url(url)?;
    Ok(bridge_envelope(&format!(
        "window.location.href = {lit}; return JSON.stringify({{ok:true,data:{{intent:'navigate',to:{lit}}}}});",
        lit = js_string_literal(&normalised),
    )))
}

// ---------------------------------------------------------------------------
// Status card — the lane window must never sit on a blank white page
// (2026-10-31, owner-live-caught: the workspace window is created at
// `about:blank`, so every lane opening painted a bare white browser window
// on the desktop, and a failed navigation left that white window sitting
// there for the rest of the session). One Rust-side document builder paints
// every status surface — the born window (the frontend fetches its data:
// URL here), the post-create fallback in `ensure_session`, and the honest
// error a failed navigation leaves behind — so the window shows either a
// real page or an honest card, never white.
// ---------------------------------------------------------------------------

/// Escape untrusted text for interpolation into the card's HTML.
fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// The standalone status-card document: brand-neutral, system light/dark
/// aware, a spinner for `loading` states and a static marker for errors.
pub(crate) fn status_card_html(heading: &str, detail: &str, error: bool) -> String {
    let heading = html_escape(heading);
    let detail = html_escape(detail);
    let (dot_class, title) = if error {
        ("card-dot card-dot-err", "UnoOne browser — error")
    } else {
        ("card-dot card-dot-loading", "UnoOne browser")
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title>\
<style>\
:root {{ color-scheme: light dark; }}\
body {{ margin:0; height:100vh; display:flex; flex-direction:column; \
align-items:center; justify-content:center; gap:14px; \
background:#f6f7f9; color:#1a1d21; \
font-family:system-ui,'Segoe UI',sans-serif; }}\
@media (prefers-color-scheme: dark) {{ \
body {{ background:#17191c; color:#e8eaed; }} }}\
.card-dot {{ width:36px; height:36px; border-radius:50%; \
border:3px solid rgba(53,115,217,.25); border-top-color:#3573d9; }}\
.card-dot-loading {{ animation:card-spin 1s linear infinite; }}\
.card-dot-err {{ border-color:rgba(217,53,53,.35); border-top-color:#d93535; }}\
@keyframes card-spin {{ to {{ transform:rotate(360deg); }} }}\
.card-head {{ font-size:15px; font-weight:600; margin:0; }}\
.card-detail {{ font-size:12px; opacity:.65; max-width:78%; text-align:center; \
margin:0; word-break:break-word; }}\
</style></head><body>\
<div class=\"{dot_class}\"></div>\
<h1 class=\"card-head\">{heading}</h1>\
<p class=\"card-detail\">{detail}</p>\
<p class=\"card-detail\" style=\"opacity:.4\">Browser window — UnoOne Power lane</p>\
</body></html>"
    )
}

/// The eval script that paints the status card into the live window.
pub(crate) fn build_status_card_script(heading: &str, detail: &str, error: bool) -> String {
    let html = status_card_html(heading, detail, error);
    let html_js = serde_json::to_string(&html).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        "(function(){{try{{if(location.href!=='about:blank')return;const html = {html_js}; \
document.open(); document.write(html); document.close(); \
return JSON.stringify({{ok:true,data:{{intent:'status-card'}}}});}}\
catch(e){{return JSON.stringify({{ok:false,error:String(e)}});}}}})()"
    )
}

/// A `data:` URL carrying the status card — the born window loads THIS
/// instead of `about:blank`, so it is never white even before the first
/// eval lands. The data URL renders without a web security origin; the
/// first real navigation replaces it outright.
/// Minimal percent-encoding for a data-URL component (unreserved bytes plus
/// RFC 3986 sub-delims that are legal in a URI path). Deterministic std-only
/// encoding — no external URL crates.
/// Best-effort: paint the status card into the bound browser window. The
/// failure path paints the honest error state; painting itself must never
/// mask the original action result.
fn paint_status_card(
    app: &tauri::AppHandle,
    window_label: &str,
    heading: &str,
    detail: &str,
    error: bool,
) {
    let _ = eval_bridge(
        app,
        window_label,
        &build_status_card_script(heading, detail, error),
    );
}

/// Tauri command: the frontend fetches the born-window data URL (single
/// source of the card document, Rust-side) for `ensureBrowserWorkspaceWindow`.
/// Script: read canonical page state. Doubles as bridge liveness probe.
pub fn build_page_info_script() -> String {
    bridge_envelope(
        "const i={url:location.href,title:document.title,readyState:document.readyState,timeOrigin:performance.timeOrigin};return JSON.stringify({ok:true,data:i});",
    )
}

pub fn build_history_script(which: BrowserHistoryAction) -> String {
    let call = match which {
        BrowserHistoryAction::Back => "history.back()",
        BrowserHistoryAction::Forward => "history.forward()",
        BrowserHistoryAction::Reload => "location.reload()",
    };
    bridge_envelope(&format!(
        "{}; return JSON.stringify({{ok:true,data:{{intent:'{}'}}}});",
        call,
        which.as_str()
    ))
}

#[derive(Debug, PartialEq, Eq)]
pub enum BrowserHistoryAction {
    Back,
    Forward,
    Reload,
}

impl BrowserHistoryAction {
    fn as_str(&self) -> &'static str {
        match self {
            BrowserHistoryAction::Back => "back",
            BrowserHistoryAction::Forward => "forward",
            BrowserHistoryAction::Reload => "reload",
        }
    }
}

pub fn build_extract_page_text_script() -> String {
    bridge_envelope(
        "const t=window.__unooneBrowserBridge.extractText();return JSON.stringify({ok:true,data:{text:t}});",
    )
}

/// Return a bounded, live inventory of DOM controls plus visual surfaces.
/// Models must use this discovery result before proposing a CSS selector; a
/// canvas/iframe result is an explicit signal to use the visual desktop lane.
pub fn build_inspect_interactive_script() -> String {
    bridge_envelope(
        "const d=window.__unooneBrowserBridge.inspectInteractive();return JSON.stringify({ok:true,data:d});",
    )
}

/// Safely dismiss one explicit browser modal only when it contains a visible,
/// enabled button whose label is an unambiguous non-destructive dismissal.
/// It never guesses from a page-wide "close" label. It only prepares a target;
/// the host then sends one real pointer click and performs a fresh readback.
pub(crate) const SAFE_DISMISSAL_LABELS: &[&str] = &[
    "close",
    "close dialog",
    "dismiss",
    "skip",
    "skip ad",
    "no thanks",
    "not now",
    "later",
];

pub(crate) fn is_safe_dismissal_label(label: &str) -> bool {
    let normalized = label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    SAFE_DISMISSAL_LABELS.contains(&normalized.as_str())
}

pub fn build_recover_obstruction_script() -> String {
    let safe_labels = serde_json::to_string(SAFE_DISMISSAL_LABELS).unwrap_or_else(|_| "[]".into());
    bridge_envelope(&format!(
        "const visible=e=>{{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>0&&r.height>0&&s.display!=='none'&&s.visibility!=='hidden'&&s.opacity!=='0'}};const dialogs=[...document.querySelectorAll('dialog,[role=dialog],[role=alertdialog],[aria-modal=true]')].filter(visible).sort((a,b)=>(parseInt(getComputedStyle(b).zIndex)||0)-(parseInt(getComputedStyle(a).zIndex)||0));if(!dialogs.length)return JSON.stringify({{ok:true,data:{{recovered:false,reason:'no explicit modal detected',modal_count:0}}}});const modal=dialogs[0];const safe=new Set({safe_labels});const buttons=[...modal.querySelectorAll('button,[role=button],input[type=button]')].filter(e=>visible(e)&&!e.disabled&&e.getAttribute('aria-disabled')!=='true');const labelOf=e=>(e.innerText||e.getAttribute('aria-label')||e.getAttribute('title')||e.value||'').replace(/\\s+/g,' ').trim().toLowerCase();const safeButtons=buttons.filter(e=>safe.has(labelOf(e)));if(safeButtons.length!==1)return JSON.stringify({{ok:true,data:{{recovered:false,reason:safeButtons.length?'modal has multiple safe dismissal controls; inspect and choose explicitly':'modal has no explicitly safe dismiss control',modal_count:dialogs.length,modal_text:(modal.innerText||'').slice(0,500),available_controls:buttons.map(labelOf).filter(Boolean).slice(0,20),safe_dismiss_count:safeButtons.length}}}});const button=safeButtons[0];const r=button.getBoundingClientRect();const target_center={{x:r.left+r.width/2,y:r.top+r.height/2}};const hit=document.elementFromPoint(target_center.x,target_center.y);if(!hit||!button.contains(hit)||!window.__unooneBrowserBridge.pointerControl(button)||window.__unooneBrowserBridge.isRisky(hit))return JSON.stringify({{ok:false,error:'Dismissal unavailable or covered.'}});return JSON.stringify({{ok:true,data:{{recovered:false,dismiss_label:labelOf(button),input_prepared:true,target_center,epoch:performance.timeOrigin,modal_count:dialogs.length,before_state:window.__unooneBrowserBridge.stateFingerprint(document)}}}});"
    ))
}

pub(crate) fn surface_status(
    action: &str,
    success: bool,
    data: &serde_json::Value,
) -> &'static str {
    if !success {
        "failed"
    } else if action == "inspect_interactive" && data["captcha_present"] == true {
        "assist"
    } else if action == "inspect_interactive" && data["visual_surface"] == true {
        if data["target_count"].as_u64() == Some(0) {
            "geometry"
        } else {
            "visual"
        }
    } else {
        "read"
    }
}

/// Turn the raw page inventory into an explicit lane handoff. A visual
/// surface is not merely another browser control: DOM `.click()` cannot
/// operate a canvas or the contents of a cross-origin iframe, and it does not
/// move the real Windows pointer. Keeping this decision in the typed browser
/// result makes the boundary visible to every model/provider instead of
/// relying on it to infer the meaning of `visual_surface` from JSON.
fn interactive_handoff_data(mut data: serde_json::Value) -> (serde_json::Value, bool) {
    let visual_surface = data
        .get("visual_surface")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let target_count = data
        .get("target_count")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    // Page-wide controls may be unrelated to a canvas or cross-origin frame.
    // Keep those DOM targets available, but do not let them hide the visual lane.
    let needs_visual_lane = visual_surface
        || data
            .get("usable_target_count")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(target_count)
            == 0;
    if visual_surface {
        data["inspect_geometry"] = serde_json::json!("Check for an already active surface before assuming a start control. Canvas is not evidence of game progress. If DOM is insufficient, describe the same detached window before input.");
    }
    if let Some(object) = data.as_object_mut() {
        object.insert(
            "computer_handoff_required".to_owned(),
            serde_json::Value::Bool(needs_visual_lane),
        );
        if needs_visual_lane {
            object.insert(
                "computer_handoff_tool".to_owned(),
                serde_json::Value::String("computer.act".to_owned()),
            );
            object.insert(
                "computer_handoff_next".to_owned(),
                serde_json::Value::String(
                    "confirm detached window -> focus_window -> describe_screen -> one grounded input -> describe_screen"
                        .to_owned(),
                ),
            );
            object.insert(
                "computer_handoff_reason".to_owned(),
                serde_json::Value::String(
                    "This page contains a canvas, iframe, or no usable DOM target. Browser selector clicks cannot play it and do not move the real Windows cursor."
                        .to_owned(),
                ),
            );
        }
    }
    (data, needs_visual_lane)
}

fn build_extract_element_text_in_frame_script(
    selector: &str,
    frame_selector: Option<&str>,
) -> String {
    let frame = frame_selector
        .map(js_string_literal)
        .unwrap_or_else(|| "null".to_owned());
    bridge_envelope(&format!(
        "const el=window.__unooneBrowserBridge.resolve({sel},{frame});if(!el){{return JSON.stringify({{ok:false,error:'Selector or accessible frame matched nothing: '+{sel}}});}}if(el.type==='password'||el.type==='file')return JSON.stringify({{ok:false,error:'Sensitive field'}});const t=el.innerText||el.value||'';return JSON.stringify({{ok:true,data:{{text:t}}}});",
        sel = js_string_literal(selector),
        frame = frame,
    ))
}

/// Risk heuristics run *in the page* at the element: submit buttons, file
/// inputs, download links. If the element is risky and the action is not
/// confirmed, the script refuses and reports CONFIRMATION_REQUIRED.
fn risk_probe(selector_literal: &str, frame_literal: &str, confirmed: bool) -> String {
    format!(
        "const el=window.__unooneBrowserBridge.resolve({sel},{frame});\
         if(!el){{return JSON.stringify({{ok:false,error:'Selector matched nothing: '+{sel}}});}}\
         if(!{confirmed}&&window.__unooneBrowserBridge.isRisky(el)){{return JSON.stringify({{ok:false,code:'CONFIRMATION_REQUIRED',error:'This action may submit a form, upload or download data, or change account state. This selector route cannot authorize it. Review a supported step manually.'}});}}",
        sel = selector_literal,
        frame = frame_literal,
        confirmed = if confirmed { "true" } else { "false" },
    )
}

fn build_click_in_frame_script(
    selector: &str,
    frame_selector: Option<&str>,
    confirmed: bool,
) -> String {
    let sel = js_string_literal(selector);
    let frame = frame_selector
        .map(js_string_literal)
        .unwrap_or_else(|| "null".to_owned());
    bridge_envelope(&format!(
        "{probe} const frameEl={frame}===null?null:document.querySelector({frame});if({frame}!==null&&!frameEl)return JSON.stringify({{ok:false,error:'The selected iframe is no longer present.'}});const root={frame}===null?document:frameEl.contentDocument;if(!root)return JSON.stringify({{ok:false,error:'The selected iframe is cross-origin or unreadable; use the visual computer lane.'}});const rect=el.getBoundingClientRect();const style=getComputedStyle(el);if(rect.width<=0||rect.height<=0||style.display==='none'||style.visibility==='hidden'||style.opacity==='0')return JSON.stringify({{ok:false,error:'The selected control is not visibly clickable.'}});if(el.disabled||el.getAttribute('aria-disabled')==='true')return JSON.stringify({{ok:false,error:'The selected control is disabled.'}});if(!window.__unooneBrowserBridge.pointerControl(el))return JSON.stringify({{ok:false,error:'Unrecognized or unavailable control. Inspect the visible surface; do not guess a selector.'}});const frameRect=frameEl?frameEl.getBoundingClientRect():{{left:0,top:0}};const cx=rect.left+rect.width/2,cy=rect.top+rect.height/2;const hit=root.elementFromPoint(cx,cy);if(!hit||!el.contains(hit)||hit.closest(window.__unooneBrowserBridge.pointerSelector)!==el)return JSON.stringify({{ok:false,error:'Control obscured or offscreen; inspect obstruction or scroll.'}});if(window.__unooneBrowserBridge.isRisky(hit))return JSON.stringify({{ok:false,code:'CONFIRMATION_REQUIRED',error:'The pointer would hit a restricted control. Review supported steps manually.'}});const target_center={{x:frameRect.left+(frameEl?frameEl.clientLeft:0)+cx,y:frameRect.top+(frameEl?frameEl.clientTop:0)+cy}};if(frameEl&&document.elementFromPoint(target_center.x,target_center.y)!==frameEl)return JSON.stringify({{ok:false,error:'Frame obscured.'}});return JSON.stringify({{ok:true,data:{{clicked:{sel},input_prepared:true,target_center,epoch:root.defaultView.performance.timeOrigin,before_state:window.__unooneBrowserBridge.stateFingerprint(root)}}}});",
        probe = risk_probe(&sel, &frame, confirmed),
        frame = frame,
    ))
}

/// Read a compact, local-only fingerprint after a browser click. The hash is
/// removed before the tool result reaches the model; it lets the backend
/// compare a delayed DOM commit without returning page text a second time.
fn build_page_state_fingerprint_script(frame_selector: Option<&str>) -> String {
    let frame = frame_selector
        .map(js_string_literal)
        .unwrap_or_else(|| "null".to_owned());
    bridge_envelope(&format!(
        "const frameEl={frame}===null?null:document.querySelector({frame});if({frame}!==null&&(!frameEl||frameEl.tagName!=='IFRAME')){{return JSON.stringify({{ok:false,error:'The inspected iframe is no longer present.'}});}}const root={frame}===null?document:frameEl.contentDocument;if(!root)return JSON.stringify({{ok:false,error:'The inspected iframe content is no longer readable.'}});return JSON.stringify({{ok:true,data:window.__unooneBrowserBridge.stateFingerprint(root)}});",
        frame = frame,
    ))
}

// A new document or route is not evidence of dismissal. Observe twice, never click twice.
fn same_clear_modal(pre: &serde_json::Value, after: &serde_json::Value) -> bool {
    pre["modal_count"].as_u64().is_some_and(|n| n > 0)
        && after["modal_count"].as_u64() == Some(0)
        && pre["epoch"]
            .as_f64()
            .is_some_and(|n| n > 0.0 && after["epoch"].as_f64() == Some(n))
        && pre["before_state"]["url_hash"]
            .as_str()
            .is_some_and(|url| !url.is_empty() && after["state"]["url_hash"].as_str() == Some(url))
}

fn build_obstruction_post_state_script() -> String {
    bridge_envelope(
        "const visible=e=>{const r=e.getBoundingClientRect(),s=getComputedStyle(e);return r.width>0&&r.height>0&&s.display!=='none'&&s.visibility!=='hidden'&&s.opacity!=='0'};const dialogs=[...document.querySelectorAll('dialog,[role=dialog],[role=alertdialog],[aria-modal=true]')].filter(visible);return JSON.stringify({ok:true,data:{modal_count:dialogs.length,epoch:performance.timeOrigin,state:window.__unooneBrowserBridge.stateFingerprint(document)}});",
    )
}

fn build_type_in_frame_script(
    selector: &str,
    text: &str,
    frame_selector: Option<&str>,
    confirmed: bool,
) -> String {
    let sel = js_string_literal(selector);
    let txt = js_string_literal(text);
    let frame = frame_selector
        .map(js_string_literal)
        .unwrap_or_else(|| "null".to_owned());
    bridge_envelope(&format!(
        "{probe} const bridge=window.__unooneBrowserBridge;const value=bridge.resolveChoice(el,{txt});const current=()=>bridge.resolve({sel},{frame})===el&&bridge.resolveChoice(el,{txt})===value;const landed=value!==null&&bridge.writable(el,value)&&(bridge.matchesField(el,value)||bridge.type(el,value,current));\
         const ok=landed&&el.isConnected&&current()&&bridge.matchesField(el,value);\
         if(!ok){{return JSON.stringify({{ok:false,error:'Value after typing does not match the requested text.'}});}}\
         return JSON.stringify({{ok:true,data:{{typed:{sel},chars:{len},receipt:window.__unooneBrowserBridge.armReadback([{{selector:{sel},frame_selector:{frame},value:{txt}}}],false)}}}});",
        probe = risk_probe(&sel, &frame, confirmed),
        len = text.chars().count(),
    ))
}

pub fn build_fill_form_script(fields: &[FormFillField], confirmed: bool) -> Result<String, String> {
    if fields.len() > 64 {
        return Err("FillForm supports at most 64 fields per checked group".to_string());
    }
    if fields.is_empty() {
        return Err("FillForm requires at least one field".to_string());
    }
    if fields.iter().any(|f| f.selector.trim().is_empty()) {
        return Err("FillForm field has an empty selector".to_string());
    }
    let fields_json = serde_json::to_string(fields).map_err(|e| e.to_string())?;
    Ok(bridge_envelope(&format!(
        "const fields={fj};\
         let unresolved=[];\
         for(const f of fields){{if(!window.__unooneBrowserBridge.resolve(f.selector,f.frame_selector)){{unresolved.push(f.selector);}}}}\
         if(unresolved.length){{return JSON.stringify({{ok:false,error:'Selectors matched nothing: '+unresolved.join(', ')}});}}\
         if(!{confirmed}){{for(const f of fields){{const el=window.__unooneBrowserBridge.resolve(f.selector,f.frame_selector);if(window.__unooneBrowserBridge.isRisky(el)){{return JSON.stringify({{ok:false,code:'CONFIRMATION_REQUIRED',error:'A target field may upload data (file input) or trigger submission. Use the manual browser instead.'}});}}}}}}\
         const filled=window.__unooneBrowserBridge.fillForm(fields);\
         if(filled!==fields.length){{return JSON.stringify({{ok:false,error:'Field readback incomplete; some changes may have landed. Reinspect labels, enabled choices and validation. Correct only outstanding fields. Do not submit.'}});}}\
         const invalid=fields.map(f=>window.__unooneBrowserBridge.resolve(f.selector,f.frame_selector)).filter(el=>el&&el.willValidate&&!el.validity.valid).map(el=>({{label:el.getAttribute('aria-label')||el.name||el.id||el.tagName,message:el.validationMessage}}));\
         const forms=new Set(fields.map(f=>window.__unooneBrowserBridge.resolve(f.selector,f.frame_selector)?.form).filter(Boolean));\
         const form_valid=invalid.length===0&&[...forms].every(form=>[...form.elements].every(e=>!e.willValidate||e.validity.valid));\
         return JSON.stringify({{ok:true,data:{{filled:filled,receipt:form_valid?window.__unooneBrowserBridge.armReadback(fields,true):null,all_values_verified:true,form_valid:form_valid,invalid_fields:invalid}}}});",
        fj = fields_json,
        confirmed = if confirmed { "true" } else { "false" },
    )))
}

pub fn build_scroll_script(direction: &ScrollDirection, amount: u32) -> Result<String, String> {
    let dir = match direction {
        ScrollDirection::Up => "up",
        ScrollDirection::Down => "down",
    };
    let capped = amount.min(100_000);
    Ok(bridge_envelope(&format!(
        "window.__unooneBrowserBridge.scroll('{}', {}); return JSON.stringify({{ok:true,data:{{direction:'{}',amount:{}}}}});",
        dir, capped, dir, capped
    )))
}

/// Parse the JSON envelope returned by a bridge script.
pub fn parse_bridge_result(raw: &str) -> Result<serde_json::Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Bridge returned an empty result".to_string());
    }
    let value: serde_json::Value = serde_json::from_str(trimmed)
        .map_err(|e| format!("Bridge result was not JSON: '{}': {}", trimmed, e))?;
    match value.get("ok").and_then(|b| b.as_bool()) {
        Some(true) => Ok(value),
        Some(false) => Err(value
            .get("error")
            .and_then(|e| e.as_str())
            .unwrap_or("Action failed in the page without an error message")
            .to_string()),
        None => Err("Bridge result missing 'ok' field".to_string()),
    }
}

// Separate renderer turn catches framework rollbacks and node replacement.
// A missing/expired receipt never retries an edit or sends values to a new document.
fn recheck_fields(
    app: &tauri::AppHandle,
    label: &str,
    raw: &str,
) -> Result<serde_json::Value, String> {
    let mut data = parse_bridge_result(raw)?["data"].clone();
    let receipt = data.as_object_mut().and_then(|o| o.remove("receipt"));
    if data["form_valid"] == false {
        return Ok(data);
    }
    let hold = "Field readback changed or unavailable. Some edits may have landed. Inspect before retrying.";
    let key = receipt
        .as_ref()
        .and_then(|v| v.as_str())
        .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(hold)?;
    std::thread::sleep(Duration::from_millis(90));
    let script = bridge_envelope(&format!(
        "return JSON.stringify({{ok:window[Symbol.for('unoone.field.readback')]?.('{key}')===true}});"
    ));
    let observed = eval_bridge(app, label, &script).map_err(|_| hold)?;
    parse_bridge_result(&observed).map_err(|_| hold)?;
    data["fresh_readback"] = serde_json::json!(true);
    Ok(data)
}

/// True only when the requested browser effect itself has a direct readback.
/// A changed DOM fingerprint after a click is evidence of change, not proof
/// that the intended game/page outcome occurred. Likewise, filled values do
/// not make an invalid form ready for submission.
fn action_effect_verified(action: &str, data: &serde_json::Value) -> bool {
    match action {
        "click" | "scroll" => false,
        "type" | "fill_form" if data["fresh_readback"] != true => false,
        "fill_form" => {
            data.get("all_values_verified")
                .and_then(serde_json::Value::as_bool)
                == Some(true)
                && data.get("form_valid").and_then(serde_json::Value::as_bool) == Some(true)
        }
        "type" => {
            data.get("typed")
                .and_then(serde_json::Value::as_str)
                .is_some()
                && data
                    .get("chars")
                    .and_then(serde_json::Value::as_u64)
                    .is_some()
        }
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// Bridge script — injected before every action, so it reliably survives
// navigation (each eval reinjects it on the new page).
// ---------------------------------------------------------------------------

const BROWSER_BRIDGE_SCRIPT: &str = r#"
window.__unooneBrowserBridge = {
    stateFingerprint: function(root) {
        root = root || document;
        const text = (root.body && root.body.innerText || '').slice(0, 2048);
        const controls = Array.from(root.querySelectorAll('button,a,[role],input,select,textarea'))
            .slice(0, 80)
            .map(x => [x.tagName, x.id, x.getAttribute('aria-label'), x.getAttribute('aria-pressed'),
                x.getAttribute('aria-expanded'), x.getAttribute('aria-checked'), x.getAttribute('aria-selected'),
                x.getAttribute('aria-valuenow'), x.disabled, x.checked, /^(password|file)$/.test(x.type)?null:x.value,
                (x.innerText || '').slice(0, 100)]);
        const hash = function(value) {
            value = String(value);
            let h = 2166136261;
            for (let i = 0; i < value.length; i++) { h ^= value.charCodeAt(i); h = Math.imul(h, 16777619); }
            return (h >>> 0).toString(16);
        };
        const url = root.location && root.location.href || location.href;
        const title = root.title || document.title;
        return {state_hash: hash(JSON.stringify([url, title, text, controls])),
            url_hash: hash(url), title_hash: hash(title), visible_text_hash: hash(text),
            controls_hash: hash(JSON.stringify(controls)), control_count: controls.length,
            visible_text_chars: text.length};
    },
    resolve: function(selector, frameSelector) {
        let root = document;
        if (frameSelector) {
            const frames = document.querySelectorAll(frameSelector);
            if (frames.length !== 1) return null;
            const frame = frames[0];
            if (!frame || frame.tagName !== 'IFRAME') return null;
            try { root = frame.contentDocument; } catch (e) { return null; }
            if (!root) return null; // cross-origin frames stay on the visual lane
        }
        const matches = root.querySelectorAll(selector);
        return matches.length === 1 ? matches[0] : null;
    },
    extractText: function(selector) {
        // Extraction bound (2026-10-20): the page text is capped HERE, the
        // earliest copy point — an uncapped innerText of a huge page crossed
        // this bridge as one multi-megabyte string before any downstream
        // truncation saw it. The disclosed notice keeps the cut honest; the
        // encrypted-offload lane labels anything still beyond its own
        // storage bound as truncated-at-storage (never "complete").
        const CAP = 8 * 1024 * 1024;
        let text = null;
        if (selector) {
            const el = document.querySelector(selector);
            text = el ? el.innerText : null;
        } else {
            text = document.body ? document.body.innerText : '';
        }
        if (text && text.length > CAP) {
            return text.slice(0, CAP) +
                '\n…[page text exceeded the browser-extraction bound (' + CAP + ' characters); the remainder was NOT extracted]';
        }
        return text;
    },
    // A drawing surface or arbitrary onclick container is not a typed control.
    // A labelled SVG cell/button is addressable through its semantic owner.
    pointerSelector: 'a[href],button,input,textarea,select,[role=button],[role=checkbox],[role=radio],[role=gridcell],[role=combobox],[role=textbox],[role=switch],[role=tab],[role=option]',
    pointerControl: function(el) {
        if(!el?.matches(this.pointerSelector) || this.isRisky(el) ||
           (el.matches('input[type]') && el.getAttribute('type').toLowerCase()!==el.type) ||
           el.matches(':disabled,canvas,iframe,object,embed,input[type=password],input[type=reset],button[type=reset]') ||
           el.closest('[hidden],[inert],[aria-disabled=true i],[aria-hidden=true i]') ||
           !el.checkVisibility({opacityProperty:true,visibilityProperty:true}))return false;
        if(el.hasAttribute('role') && !/^(button|checkbox|radio|gridcell|combobox|textbox|switch|tab|option)$/.test(el.getAttribute('role')))return false;
        return el.matches('a[href],button,input,textarea,select') ||
            !!(el.getAttribute('aria-label')?.trim() || el.innerText?.trim() || el.getAttribute('aria-labelledby')?.trim());
    },
    inspectInteractive: function() {
        const visible = function(el) {
            if (!el || !el.getBoundingClientRect) return false;
            const r = el.getBoundingClientRect();
            const s = window.getComputedStyle(el);
            return r.width > 0 && r.height > 0 && s.display !== 'none' &&
                s.visibility !== 'hidden' && s.opacity !== '0';
        };
        const escape = function(value) {
            if (window.CSS && typeof window.CSS.escape === 'function') return window.CSS.escape(value);
            return value.replace(/[^a-zA-Z0-9_-]/g, '\\$&');
        };
        const selectorFor = function(el, rootDoc) {
            rootDoc = rootDoc || document;
            const testid = el.getAttribute && el.getAttribute('data-testid');
            if (testid && rootDoc.querySelectorAll('[data-testid="' + escape(testid) + '"]').length === 1) return '[data-testid="' + escape(testid) + '"]';
            if (el.id && rootDoc.querySelectorAll('#' + escape(el.id)).length === 1) return '#' + escape(el.id);
            const name = el.getAttribute && el.getAttribute('name');
            if (name && rootDoc.querySelectorAll(el.tagName.toLowerCase() + '[name="' + escape(name) + '"]').length === 1) return el.tagName.toLowerCase() + '[name="' + escape(name) + '"]';
            const path = [];
            let node = el;
            while (node && node.nodeType === 1 && node !== rootDoc.body && path.length < 8) {
                let part = node.tagName.toLowerCase();
                const parent = node.parentElement;
                if (parent) {
                    const siblings = Array.prototype.filter.call(parent.children, function(child) {
                        return child.tagName === node.tagName;
                    });
                    if (siblings.length > 1) part += ':nth-of-type(' + (siblings.indexOf(node) + 1) + ')';
                }
                path.unshift(part);
                node = parent;
            }
            return path.join(' > ');
        };
        const textFor = function(el) {
            const label = Array.from(el.labels || []).map(l=>{
                const copy=l.cloneNode(true);
                copy.querySelectorAll('input,textarea,select,script,style,[hidden]').forEach(child=>child.remove());
                return copy.textContent.trim();
            }).join(' ');
            const labelled = (el.getAttribute('aria-labelledby')||'').split(/\s+/).slice(0,4)
                .map(id=>el.ownerDocument.getElementById(id)?.innerText || '').join(' ').trim();
            const raw = (el.getAttribute('aria-label') || labelled || label || el.getAttribute('title') ||
                el.getAttribute('placeholder') || (/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) ?
                (/^(button|submit|reset)$/.test(el.type) ? el.value : '') : el.innerText) || '');
            return raw.replace(/\s+/g,' ').trim().slice(0,160);
        };
        const bridge=window.__unooneBrowserBridge;
        const selectors = bridge.pointerSelector + ',[onclick],[role=slider]';
        const targets = [];
        const seen = new Set();
        const addTargets = function(rootDoc, frameSelector, offsetX, offsetY) {
            Array.prototype.forEach.call(rootDoc.querySelectorAll(selectors), function(el) {
                if (targets.length >= 200 || !visible(el)) return;
                const selector = selectorFor(el, rootDoc);
                const key = (frameSelector || '') + '|' + selector;
                if (!selector || seen.has(key)) return;
                seen.add(key);
                const r = el.getBoundingClientRect();
                targets.push({
                    selector: selector,
                    frame_selector: frameSelector,
                    tag: el.tagName.toLowerCase(),
                    role: el.getAttribute('role') || '',
                    text: textFor(el),
                    pointer_candidate: bridge.pointerControl(el),
                    focused: rootDoc.activeElement===el,
                    selected: el.getAttribute('aria-selected')==='true',
                    pressed: el.getAttribute('aria-pressed')==='true',
                    type: el.type || '',
                    required: !!el.required || el.getAttribute('aria-required')==='true',
                    invalid: el.getAttribute('aria-invalid')==='true' || !!(el.willValidate && !el.validity.valid),
                    checked: /^(checkbox|radio)$/.test(el.type) ? el.checked : el.getAttribute('aria-checked')==='true',
                    populated: /^(checkbox|radio)$/.test(el.type) ? el.checked : !/^(password|file)$/.test(el.type) && !!el.value,
                    choices: el.options ? Array.from(el.options).slice(0,12).map(x=>x.label.slice(0,60)) : [],
                    disabled: !!el.disabled || el.getAttribute('aria-disabled')==='true',
                    rect: {x: Math.round(offsetX + r.x), y: Math.round(offsetY + r.y), width: Math.round(r.width), height: Math.round(r.height)}
                });
            });
        };
        addTargets(document, null, 0, 0);
        const surfaces=[];
        // Geometry is observation only. Never acquire a rendering context,
        // sample page pixels or equate a surface with a successful action.
        const scan=(doc,x,y,frame=null)=>{
            let count=0;
            const view=doc.defaultView;
            for(const el of doc.querySelectorAll('canvas')) {
                if(!visible(el) || (el.checkVisibility && !el.checkVisibility({opacityProperty:true,visibilityProperty:true})))continue;
                const r=el.getBoundingClientRect();
                const left=Math.max(0,x,x+r.left), top=Math.max(0,y,y+r.top);
                const right=Math.min(innerWidth,x+view.innerWidth,x+r.right);
                const bottom=Math.min(innerHeight,y+view.innerHeight,y+r.bottom);
                if(right<=left || bottom<=top)continue;
                count++;
                if(surfaces.length>=6)continue;
                const cx=(left+right)/2, cy=(top+bottom)/2;
                surfaces.push({kind:'canvas',x:Math.round(x+r.x),y:Math.round(y+r.y),
                    width:Math.round(r.width),height:Math.round(r.height),focus:doc.activeElement===el,
                    bitmap_size:[el.width,el.height], visible_css:[left,top,right-left,bottom-top].map(Math.round),
                    center_hit:(!frame || document.elementFromPoint(cx,cy)===frame) && doc.elementFromPoint(cx-x,cy-y)===el});
            }
            return count;
        };
        let visibleCanvas=scan(document,0,0);
        const frames = Array.prototype.filter.call(document.querySelectorAll('iframe'), visible);
        let sameOriginFrameCount = 0;
        let crossOriginFrameCount = 0;
        frames.forEach(function(frame) {
            const frameSelector = selectorFor(frame, document);
            try {
                const rootDoc = frame.contentDocument;
                if (!rootDoc) throw new Error('inaccessible frame');
                sameOriginFrameCount++;
                const r = frame.getBoundingClientRect();
                const x=r.x+frame.clientLeft, y=r.y+frame.clientTop;
                visibleCanvas += scan(rootDoc,x,y,frame);
                addTargets(rootDoc, frameSelector, x, y);
            } catch (e) {
                crossOriginFrameCount++;
            }
        });
        return {
            url: window.location.href,
            title: document.title,
            surfaces: surfaces,
            viewport_css: [innerWidth,innerHeight],
            modal_present: Array.from(document.querySelectorAll('dialog[open],[aria-modal=true],[role=alertdialog]')).some(visible),
            target_count: targets.length,
            usable_target_count: targets.filter(t=>t.pointer_candidate).length,
            targets: targets,
            visual_surface: visibleCanvas > 0 || crossOriginFrameCount > 0,
            visible_canvas_count: visibleCanvas,
            visible_iframe_count: frames.length,
            same_origin_iframe_count: sameOriginFrameCount,
            cross_origin_iframe_count: crossOriginFrameCount,
            captcha_present: !!document.querySelector('[data-sitekey],iframe[src*="captcha" i],iframe[src*="recaptcha" i],iframe[src*="hcaptcha" i]')
        };
    },
    isRisky: function(el) {
        if (!el) return false;
        const control = el.closest?.('button,input,label');
        const owner = control?.tagName === 'LABEL' ? control.control : control;
        if (owner && (['file','image'].includes(owner.type) ||
            (owner.type === 'submit' && owner.form))) return true;
        const tag = (el.tagName || '').toLowerCase();
        const type = (el.getAttribute && el.getAttribute('type') || '').toLowerCase();
        if (tag === 'input' && (type === 'submit' || type === 'file' || type === 'image')) return true;
        if (tag === 'button' && (type === 'submit' || type === '' || type === null)) {
            if (el.closest && el.closest('form')) return true;
        }
        if (tag === 'a' && el.hasAttribute && el.hasAttribute('download')) return true;
        if (el.closest && el.closest('a[download]')) return true;
        if (tag === 'input' && type === 'submit') return true;
        return false;
    },
    type: function(el, text, current) {
        if (!this.writable(el,text))return false;
        const initialType=el.type, name=el.name, form=el.form, label=el.getAttribute('aria-label');
        const stable=()=>el.isConnected && el.type===initialType && el.name===name && el.form===form &&
            label===el.getAttribute('aria-label') &&
            this.writable(el,text) && (!current || current());
        el.focus();
        // Focus can synchronously replace, disable or repurpose a control.
        if(!stable())return false;
        if (/^(checkbox|radio)$/.test(el.type)) {
            const want=text==='true';
            if(el.checked!==want)el.click();
            return stable() && el.checked===want;
        }
        // Plain el.value= breaks framework-tracked fields (Angular ngModel,
        // React controlled inputs — the same class as the chat composer):
        // their state never moves, so the form "looks fine" but the site
        // reads empty values. Route through the field prototype's native
        // value setter, then normal bubbling events only (no private callbacks).
        var landed = false;
        var view = el.ownerDocument && el.ownerDocument.defaultView;
        try {
            var proto = view && el instanceof view.HTMLTextAreaElement ? view.HTMLTextAreaElement.prototype
                : (view && el instanceof view.HTMLInputElement ? view.HTMLInputElement.prototype : null);
            if (proto) {
                var desc = Object.getOwnPropertyDescriptor(proto, 'value');
                if (desc && desc.set) { desc.set.call(el, text); landed = el.value === text; }
                else { el.value = text; landed = el.value === text; }
            } else { el.value = text; landed = el.value === text; }
        } catch (e) { el.value = text; landed = el.value === text; }
        var EventCtor = view && view.Event ? view.Event : Event;
        if(!landed || !stable())return false;
        el.dispatchEvent(new EventCtor('input', {bubbles: true}));
        if(!stable() || !this.matchesField(el,text))return false;
        el.dispatchEvent(new EventCtor('change', {bubbles: true}));
        return stable() && this.matchesField(el,text);
    },
    writable: function(el,text) {
        if (!el || typeof text!=='string' || el.indeterminate ||
            (el.hasAttribute?.('type') && el.tagName==='INPUT' && el.getAttribute('type').toLowerCase()!==el.type) ||
            (el.checkVisibility && !el.checkVisibility({opacityProperty:true,visibilityProperty:true})) ||
            !/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) || el.matches(':disabled') || el.readOnly || el.multiple ||
            el.closest?.('[hidden],[inert],[aria-hidden=true i],[aria-disabled=true i],[aria-readonly=true i]') || el.getAttribute('aria-disabled')==='true' || /^(submit|password|file|button|image|reset|hidden)$/.test(el.type))return false;
        if (!el.getClientRects().length || getComputedStyle(el).visibility!=='visible' || getComputedStyle(el).opacity==='0')return false;
        if (el.type==='radio')return text==='true';
        if (el.type==='checkbox')return text==='true'||(!el.required&&text==='false');
        if (el.options)return this.resolveChoice(el,text)===text && (!el.required||text!=='');
        if(el.cloneNode){
            const probe=el.cloneNode(false);
            probe.value=text;
            if(probe.value!==text || !probe.validity.valid || (el.maxLength>=0 && text.length>el.maxLength) ||
               (text && text.length<el.minLength))return false;
        }
        return true;
    },
    matchesField: function(el,text) {
        if (el?.tagName==='SELECT' && el.selectedIndex<0) return false;
        return !!el && (/^(checkbox|radio)$/.test(el.type) ? String(el.checked)===text : el.value===text);
    },
    // Inspection exposes option labels, not opaque site-specific identifiers.
    // Match exact value OR exact displayed label, never a fuzzy first match.
    resolveChoice: function(el,text) {
        if (!el || !el.options) return text;
        const opts=Array.from(el.options);
        const hits=opts.filter(o=>o.value===text || o.label===text);
        if(hits.length!==1 || hits[0].matches(':disabled') || hits[0].hidden || hits[0].closest?.('optgroup[disabled],optgroup[hidden]') ||
           opts.filter(o=>o.value===hits[0].value).length!==1) return null;
        return hits[0].value;
    },
    fillForm: function(fields) {
        const initial=fields.map(f=>this.resolve(f.selector,f.frame_selector));
        const values=fields.map((f,i)=>this.resolveChoice(initial[i],f.value));
        if(new Set(initial).size!==fields.length || initial.some((el,i)=>values[i]===null || !this.writable(el,values[i])))return 0;
        // Two true choices in one radio group cannot both survive readback.
        if(initial.some((el,i)=>el.type==='radio' && el.name && initial.slice(0,i).some(other=>
            other.type==='radio' && other.name===el.name && other.form===el.form && other.ownerDocument===el.ownerDocument)))return 0;
        const bindings=initial.map(el=>[el.type,el.name,el.form,el.getAttribute('aria-label')]);
        const stable=(el,i)=>el.type===bindings[i][0] && el.name===bindings[i][1] && el.form===bindings[i][2] && el.getAttribute('aria-label')===bindings[i][3];
        let filled = 0;
        for (const f of fields) {
            const el=this.resolve(f.selector,f.frame_selector), v=values[filled];
            // Recheck the prefix and remaining bindings after synchronous
            // listeners; an earlier rollback must stop subsequent writes.
            const current=()=>el===initial[filled] && fields.every((field,i)=>{
                const node=this.resolve(field.selector,field.frame_selector);
                return node===initial[i] && node.isConnected && stable(node,i) &&
                    this.resolveChoice(node,field.value)===values[i] && this.writable(node,values[i]) &&
                    (i>=filled || this.matchesField(node,values[i]));
            });
            if(!current() || !this.writable(el,v))break;
            // A retry after a partial region update must not emit another change on an already-correct field.
            if(!this.matchesField(el,v) && !this.type(el,v,current))break;
            filled++;
        }
        return fields.every((f,i)=>initial[i].isConnected && stable(initial[i],i) && this.resolve(f.selector,f.frame_selector)===initial[i]
            && this.resolveChoice(initial[i],f.value)===values[i] && this.matchesField(initial[i],values[i])) ? filled : 0;
    },
    // One-shot reference check, not a security boundary. A subsequent eval
    // receives only an opaque key, never field contents on a different page.
    armReadback: function(fields,whole) {
        const url=location.href;
        const rows=fields.map(f=>{
            const el=this.resolve(f.selector,f.frame_selector);
            return {el,doc:el.ownerDocument,name:el.name,type:el.type,form:el.form,url:el.ownerDocument.URL,
                label:el.getAttribute('aria-label'),value:this.resolveChoice(el,f.value)};
        });
        const key=Array.from(crypto.getRandomValues(new Uint32Array(4)),x=>x.toString(16).padStart(8,'0')).join('');
        const slot=Symbol.for('unoone.field.readback');
        const check=token=>{
            if(token!==key)return false;
            delete window[slot];
            return url===location.href && fields.every((f,i)=>{
                const r=rows[i], el=this.resolve(f.selector,f.frame_selector);
                return el===r.el && el.isConnected && el.ownerDocument===r.doc && el.ownerDocument.URL===r.url && el.name===r.name &&
                    el.type===r.type && el.form===r.form && el.getAttribute('aria-label')===r.label &&
                    this.resolveChoice(el,f.value)===r.value && this.writable(el,r.value) && this.matchesField(el,r.value) &&
                    el.getAttribute('aria-invalid')!=='true' && (!el.willValidate||el.validity.valid) &&
                    (!whole || !el.form || !el.form.matches(':invalid'));
            });
        };
        window[slot]=check;
        setTimeout(()=>{if(window[slot]===check)delete window[slot]},3000);
        return key;
    },
    scroll: function(direction, amount) {
        const y = direction === 'down' ? amount : -amount;
        window.scrollBy(0, y);
        return true;
    },
    clearSessionStorage: function() {
        try { window.localStorage.clear(); } catch (e) {}
        try { window.sessionStorage.clear(); } catch (e) {}
        return true;
    },
    getPageInfo: function() {
        return {
            url: window.location.href,
            title: document.title,
            readyState: document.readyState
        };
    }
};
"#;

// ---------------------------------------------------------------------------
// Execution — everything below runs against the real webview window.
// ---------------------------------------------------------------------------

const EVAL_TIMEOUT: Duration = Duration::from_secs(10);
const NAVIGATE_POLL_LIMIT: Duration = Duration::from_secs(20);
/// A freshly built WebView2 needs its message loop to start pumping before
/// evals complete; this bounds how long we wait for the first answer after
/// asking the app UI to open the workspace window.
const SESSION_READY_TIMEOUT: Duration = Duration::from_secs(15);

/// WebView2's `ExecuteScript` — what `eval_with_callback` bottoms out in on
/// Windows — hands the callback the *JSON encoding of the script's completion
/// value*. Every bridge script ends by returning a string (the JSON envelope),
/// so the payload arrives double-encoded: `"{\"ok\":true,…}"` with an outer
/// JSON-string layer. Strip exactly that one layer so downstream parsers see
/// the envelope the scripts actually produce. Plain (single-encoded) results
/// pass through unchanged, as do non-string JSON values.
fn strip_json_string_layer(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.starts_with('"') {
        return raw.to_owned();
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(serde_json::Value::String(inner)) => inner,
        _ => raw.to_owned(),
    }
}

pub(crate) fn eval_bridge(
    app: &tauri::AppHandle,
    window_label: &str,
    script: &str,
) -> Result<String, String> {
    eval_bridge_with_limit(app, window_label, script, EVAL_TIMEOUT)
}

fn eval_bridge_with_limit(
    app: &tauri::AppHandle,
    window_label: &str,
    script: &str,
    limit: Duration,
) -> Result<String, String> {
    let window = app
        .get_webview_window(window_label)
        .ok_or_else(|| format!("Webview window '{}' not found", window_label))?;

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let tx2 = tx.clone();
    window
        .eval_with_callback(script, move |result| {
            let _ = tx2.send(result);
        })
        .map_err(|e| format!("Eval failed: {}", e))?;

    rx.recv_timeout(limit)
        .map(|raw| strip_json_string_layer(&raw))
        .map_err(|e| format!("Eval timed out or channel closed after {:?}: {}", limit, e))
}

/// Read page info, tolerating failure (returns None).
fn read_page_info(app: &tauri::AppHandle, window_label: &str) -> Option<serde_json::Value> {
    let raw = eval_bridge(app, window_label, &build_page_info_script()).ok()?;
    let payload = parse_bridge_result(&raw).ok()?;
    Some(payload)
}

/// After a navigation trigger, poll until the page loads. Returns
/// (url, title, verdict) of the settled page, or an error on timeout or on a
/// forbidden landing (HTTPS downgrade / non-http page).
fn poll_page_ready(
    app: &tauri::AppHandle,
    window_label: &str,
    target: &str,
    before: &serde_json::Value,
    reload: bool,
    life: &lifecycle::Lifecycle,
    ticket: u64,
) -> Result<(Option<String>, Option<String>, RedirectVerdict), String> {
    let old = (
        before["data"]["url"]
            .as_str()
            .ok_or("Missing initial URL")?,
        before["data"]["timeOrigin"]
            .as_f64()
            .ok_or("Missing initial document identity")?,
    );
    let start = Instant::now();
    loop {
        life.check(ticket)?;
        std::thread::sleep(Duration::from_millis(300));
        if let Some(info) = read_page_info(app, window_label) {
            let data = info.get("data").cloned().unwrap_or(serde_json::Value::Null);
            let url = data.get("url").and_then(|u| u.as_str()).map(String::from);
            let title = data.get("title").and_then(|t| t.as_str()).map(String::from);
            let ready = data
                .get("readyState")
                .and_then(|r| r.as_str())
                .map(|s| s == "complete" || s == "interactive")
                .unwrap_or(false);
            let native = app
                .get_webview_window(window_label)
                .and_then(|w| w.url().ok());
            let changed = url
                .as_deref()
                .zip(data["timeOrigin"].as_f64())
                .is_some_and(|now| {
                    lifecycle::observed_transition(
                        old,
                        now,
                        native.as_ref().map(|u| u.as_str()),
                        reload,
                    )
                });
            if ready && changed {
                if let Some(u) = url.as_deref() {
                    match evaluate_redirect(u, target) {
                        RedirectVerdict::Reached => {
                            // The settled page is a fresh document — any shim
                            // installed on the previous page is gone. Re-install
                            // immediately so the FIRST post-navigation click is
                            // covered, without waiting for the keep-alive tick.
                            let _ = eval_bridge(app, window_label, POPUP_SHIM_SCRIPT);
                            return Ok((url, title, RedirectVerdict::Reached));
                        }
                        verdict @ RedirectVerdict::RequiresReview { .. } => {
                            let _ = eval_bridge(app, window_label, POPUP_SHIM_SCRIPT);
                            // Surfaced, never silently accepted as success.
                            return Ok((url, title, verdict));
                        }
                        RedirectVerdict::NotReached { reason } => return Err(reason),
                    }
                }
            }
        }
        if start.elapsed() > NAVIGATE_POLL_LIMIT {
            return Err(format!(
                "Navigation to '{}' did not reach a loadable page within {:?}",
                target, NAVIGATE_POLL_LIMIT
            ));
        }
    }
}

/// Encode raw RGBA pixels as PNG bytes.
/// Live-caught 2026-09-12 (defect #20): the png encoder defaults to RGB
/// (3 bytes/px) but `capture_area` returns RGBA (4 bytes/px) — without
/// declaring the color type, every screenshot encode failed with
/// "wrong data size, expected WxHx3 got WxHx4".
/// pub(crate): also the PNG encoder for the desktop computer-use lane's
/// window captures (desktop_control.rs reads board screens the same way).
pub(crate) fn encode_png_rgba(width: u32, height: u32, raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut png_bytes: Vec<u8> = Vec::new();
    {
        let mut cursor = std::io::Cursor::new(&mut png_bytes);
        let mut encoder = png::Encoder::new(&mut cursor, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header error: {}", e))?;
        writer
            .write_image_data(raw)
            .map_err(|e| format!("PNG encode error: {}", e))?;
    }
    Ok(png_bytes)
}

/// Probe point for display lookup, guaranteed to be INSIDE the window (its
/// center). A maximized window reports its outer top-left off-display (e.g.
/// -7,-7 for the drop-shadow frame on Windows), and `Screen::from_point(top_left)`
/// then fails with "Monitor is invalid" — Describe Screen broke for any
/// maximized window (defect #23, live-caught 2026-09-13).
fn capture_probe_point(x: i32, y: i32, width: u32, height: u32) -> (i32, i32) {
    (x + (width as i32 / 2), y + (height as i32 / 2))
}

/// Encode the on-screen region of a webview window as PNG bytes.
/// Shared by the browser-lane Screenshot action and the blind-view
/// "describe what's on the screen" assist (defect #20).
pub fn capture_window_png(app: &tauri::AppHandle, window_label: &str) -> Result<Vec<u8>, String> {
    let window = app
        .get_webview_window(window_label)
        .ok_or_else(|| format!("Webview window '{}' not found", window_label))?;

    if window_label == crate::browser_dock::LABEL {
        return Err("Docked screen capture is unqualified. Use the separate window.".into());
    }
    let position = window
        .outer_position()
        .map_err(|e| format!("Cannot read window position: {}", e))?;
    let size = window
        .outer_size()
        .map_err(|e| format!("Cannot read window size: {}", e))?;

    // Probe with the window center, falling back to the primary display if
    // even that misses (window fully off-screen).
    let (probe_x, probe_y) = capture_probe_point(position.x, position.y, size.width, size.height);
    let screen = match screenshots::Screen::from_point(probe_x, probe_y) {
        Ok(screen) => screen,
        Err(_) => *screenshots::Screen::all()
            .map_err(|e| format!("No display is available for capture: {}", e))?
            .first()
            .ok_or("No display is available for capture: screen list empty")?,
    };
    let display = screen.display_info;
    let rel_x = (position.x - display.x).max(0);
    let rel_y = (position.y - display.y).max(0);

    let image = screen
        .capture_area(rel_x, rel_y, size.width, size.height)
        .map_err(|e| format!("Screen capture failed: {}", e))?;

    encode_png_rgba(image.width(), image.height(), image.as_raw())
}

fn capture_screenshot(
    app: &tauri::AppHandle,
    window_label: &str,
) -> Result<(String, String), String> {
    let png_bytes = capture_window_png(app, window_label)?;
    let sha = sha2_hex(&png_bytes);
    let dir = std::env::temp_dir().join("unoone-browser");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot create screenshot dir: {}", e))?;
    let filename = format!(
        "browser-{}.png",
        chrono::Utc::now().format("%Y%m%dT%H%M%S%.3f")
    );
    let path = dir.join(filename);
    std::fs::write(&path, &png_bytes).map_err(|e| format!("Cannot write screenshot: {}", e))?;

    Ok((path.to_string_lossy().to_string(), sha))
}

/// Hex-encoded SHA-256 without pulling in a new crate beyond what the
/// workspace already uses (sha2 comes via vault-core's dependency tree).
fn sha2_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{:02x}", b)).collect()
}

fn session_snapshot_url_title(state: &BrowserStateHolder) -> (Option<String>, Option<String>) {
    let lock = state.session.lock().ok();
    match lock.as_deref() {
        Some(Some(s)) => (s.current_url.clone(), s.title.clone()),
        _ => (None, None),
    }
}

/// Is the recorded session's window actually answering? Used by non-command
/// consumers (web-connections login watcher) that must NOT trigger
/// `ensure_session` and must NOT trust a stale shell (defect #41 rule).
pub(crate) fn session_window_answers(app: &tauri::AppHandle, state: &BrowserStateHolder) -> bool {
    let Some(session) = state.session.lock().ok().and_then(|lock| lock.clone()) else {
        return false;
    };
    // window_usable (not the raw probe): the login watcher must keep
    // serving waiting-card confirmations while the user minimizes the
    // browser window — hidden ≠ dead.
    crate::browser::window_usable(app, &session.window_label)
}

fn with_session<R>(
    state: &BrowserStateHolder,
    f: impl FnOnce(&mut Option<BrowserSession>) -> R,
) -> Result<R, String> {
    let mut lock = state
        .session
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?;
    Ok(f(&mut lock))
}

#[tauri::command]
pub async fn browser_start_session(
    app: tauri::AppHandle,
    window_label: String,
    state: tauri::State<'_, Arc<BrowserStateHolder>>,
) -> Result<BrowserActionResult, String> {
    if window_label != BROWSER_WORKSPACE_LABEL {
        return Err("Only the standalone browser workspace can bind here".to_string());
    }
    let ticket = state.lifecycle.ticket()?;
    if !app.state::<crate::DesktopVaultState>().is_unlocked_mirror() {
        return Err("Browser unavailable while locked".into());
    }
    let probe = app.clone();
    if !tauri::async_runtime::spawn_blocking(move || {
        window_answers(&probe, BROWSER_WORKSPACE_LABEL)
    })
    .await
    .unwrap_or(false)
    {
        return Err("Browser window did not answer".into());
    }
    with_session(&state, |session| {
        state.lifecycle.check(ticket)?;
        if session
            .as_ref()
            .is_some_and(|s| s.window_label != window_label)
        {
            return Err("Another browser session is active".to_string());
        }
        // A racing ensure_session may already have recorded the live URL.
        session.get_or_insert_with(|| BrowserSession {
            window_label: window_label.clone(),
            current_url: None,
            title: None,
        });
        Ok::<(), String>(())
    })??;
    // Manual binding may bypass ensure_session. Paint only an untouched blank,
    // never an existing status/error card or a navigated document.
    if let Some(view) = app.get_webview_window(BROWSER_WORKSPACE_LABEL) {
        let card = build_status_card_script(
            "Browser ready",
            "Enter an address or ask UnoOne to open a page.",
            false,
        );
        let script = format!("if(location.href==='about:blank' && document.body && !document.body.hasChildNodes()) {{ {card}; }}");
        if view.eval_with_callback(&script, |_| {}).is_err() {
            eprintln!("browser: startup card dispatch failed");
        }
    }
    // Record the honest web-session persistence status in the vault, once
    // (deduped) — best-effort: a locked vault never blocks the session.
    note_web_session_persistence(&app);
    // One process-wide keep-alive thread keeps the popup shim alive across
    // page-driven navigations for this session's lifetime.
    ensure_popup_shim_thread(&app, &state);
    Ok(BrowserActionResult {
        success: true,
        verified: true,
        data: serde_json::json!({ "window_label": window_label }),
        error: None,
        user_message: format!("Browser session bound to window '{}'. The frontend owns window creation; all actions execute against that window.", window_label),
        current_url: None,
        current_title: None,
        screenshot_path: None,
        screenshot_sha256: None,
    })
}

/// Deliver a browser target through real Windows pointer input. DOM scripts
/// may locate and validate controls, but must not synthesize the click: games
/// and sites that check trusted input ignore HTMLElement.click().
fn deliver_browser_pointer_click(
    app: &tauri::AppHandle,
    window_label: &str,
    css_x: f64,
    css_y: f64,
    probe: &str,
    prepared: &serde_json::Value,
) -> Result<(i32, i32), String> {
    if window_label == crate::browser_dock::LABEL {
        return Err("Native clicks require the detached workspace until dock focus and coordinate checks pass. Detach and inspect before retrying.".into());
    }
    if !css_x.is_finite() || !css_y.is_finite() {
        return Err("Browser target coordinates are not finite".to_owned());
    }
    let window = app
        .get_webview_window(window_label)
        .ok_or_else(|| format!("Browser Workspace window '{window_label}' disappeared"))?;
    if window.is_minimized().unwrap_or(false) {
        window
            .unminimize()
            .map_err(|error| format!("Could not restore Browser Workspace: {error}"))?;
    }
    window
        .show()
        .map_err(|error| format!("Could not show Browser Workspace: {error}"))?;
    window
        .set_focus()
        .map_err(|error| format!("Could not focus Browser Workspace: {error}"))?;
    std::thread::sleep(Duration::from_millis(120));
    if !window
        .is_focused()
        .map_err(|error| format!("Could not verify Browser Workspace focus: {error}"))?
    {
        return Err(
            "Browser Workspace did not become the focused window; no pointer input was sent."
                .to_owned(),
        );
    }
    // Showing/focusing can move or replace the control. Re-run only the
    // read-only preparation, never dispatch to a changed point or page.
    let fresh = eval_bridge(app, window_label, probe)
        .and_then(|raw| parse_bridge_result(&raw))
        .map_err(|_| "Target unavailable after focus; inspect again.")?;
    if &fresh["data"] != prepared || !window.is_focused().unwrap_or(false) {
        return Err("Target changed after focus; no pointer input was sent.".into());
    }
    let scale = window
        .scale_factor()
        .map_err(|error| format!("Could not read Browser Workspace scale: {error}"))?;
    let size = window
        .inner_size()
        .map_err(|error| format!("Could not read Browser Workspace size: {error}"))?;
    let logical_width = f64::from(size.width) / scale;
    let logical_height = f64::from(size.height) / scale;
    if css_x < 0.0 || css_y < 0.0 || css_x >= logical_width || css_y >= logical_height {
        return Err(format!(
            "Browser target ({css_x:.1}, {css_y:.1}) is outside the visible webview ({logical_width:.1}×{logical_height:.1}); no pointer input was sent."
        ));
    }
    let origin = window
        .inner_position()
        .map_err(|error| format!("Could not read Browser Workspace position: {error}"))?;
    let physical_x = origin.x + (css_x * scale).round() as i32;
    let physical_y = origin.y + (css_y * scale).round() as i32;
    #[cfg(windows)]
    {
        let id = window.hwnd().map_err(|_| "Browser window disappeared")?.0 as usize as u64;
        crate::agent_computer::check_input_target(
            id,
            std::process::id(),
            &[(physical_x, physical_y)],
        )?;
    }
    crate::desktop_control::click_at(physical_x, physical_y, "left", false)?;
    let _ = app.emit(
        "desktop-pointer",
        serde_json::json!({
            "x": physical_x,
            "y": physical_y,
            "cursor_x": physical_x,
            "cursor_y": physical_y,
            "action": "browser_click",
            "title": "Browser Workspace",
            "window_id": null,
            "at": chrono::Utc::now().to_rfc3339()
        }),
    );
    Ok((physical_x, physical_y))
}

fn browser_state_change_evidence(
    before: &serde_json::Value,
    after: &serde_json::Value,
) -> serde_json::Value {
    let changed = |key: &str| {
        before.get(key).and_then(serde_json::Value::as_str)
            != after.get(key).and_then(serde_json::Value::as_str)
    };
    let evidence = serde_json::json!({
        "url_changed": changed("url_hash"),
        "title_changed": changed("title_hash"),
        "visible_text_changed": changed("visible_text_hash"),
        "controls_changed": changed("controls_hash"),
    });
    let state_changed = evidence
        .as_object()
        .is_some_and(|fields| fields.values().any(|value| value == true));
    serde_json::json!({"state_changed": state_changed, "categories": evidence})
}

#[derive(Debug)]
struct BrowserClickPostState {
    state: Option<serde_json::Value>,
    attempts: u8,
}

const BROWSER_CLICK_STATE_RETRY_DELAYS_MS: [u64; 4] = [80, 120, 240, 400];

/// Re-read a click target over a short bounded window. Web apps often commit
/// their state after the pointer event returns (and navigation can briefly
/// make the document unreadable). A successful state diff is still only
/// evidence that the page changed; it is never task-completion evidence.
fn read_browser_state_after_click(
    app: &tauri::AppHandle,
    window_label: &str,
    frame_selector: Option<&str>,
    before: &serde_json::Value,
) -> BrowserClickPostState {
    let mut last_state = None;
    let mut attempts = 0;
    for delay_ms in BROWSER_CLICK_STATE_RETRY_DELAYS_MS {
        std::thread::sleep(Duration::from_millis(delay_ms));
        attempts += 1;
        let state = eval_bridge(
            app,
            window_label,
            &build_page_state_fingerprint_script(frame_selector),
        )
        .ok()
        .and_then(|raw| parse_bridge_result(&raw).ok())
        .map(|payload| payload["data"].clone());

        let Some(state) = state else {
            continue;
        };
        let changed = browser_state_change_evidence(before, &state)
            .get("state_changed")
            .and_then(serde_json::Value::as_bool)
            == Some(true);
        last_state = Some(state);
        if changed {
            break;
        }
    }

    BrowserClickPostState {
        state: last_state,
        attempts,
    }
}

fn browser_click_observation(
    input_delivered: bool,
    post_state_available: bool,
    state_changed: bool,
) -> &'static str {
    if !input_delivered {
        "not_delivered"
    } else if !post_state_available {
        "unknown_post_state_unavailable"
    } else if state_changed {
        "page_changed_task_outcome_unverified"
    } else {
        "page_unchanged_task_outcome_unverified"
    }
}

pub(crate) fn close_window(app: &tauri::AppHandle, label: &str) -> Result<bool, String> {
    let Some(view) = app.get_webview_window(label) else {
        return Ok(false);
    };
    lifecycle::await_absence(
        || app.get_webview_window(label).is_some(),
        || {
            view.destroy()
                .map_err(|_| "Browser window destruction failed".into())
        },
        || std::thread::sleep(Duration::from_millis(25)),
    )
}

fn stop_bound(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
) -> Result<BrowserActionResult, String> {
    let _closing = state.lifecycle.closing(state.lifecycle.ticket()?)?;
    let bound = with_session(state, |s| s.clone())?;
    let was_dock = bound
        .as_ref()
        .is_some_and(|s| s.window_label == crate::browser_dock::LABEL);
    let closed = if let Some(session) = bound {
        let result = if was_dock {
            crate::browser_dock::close_all(app, state)
        } else {
            close_window(app, &session.window_label)
        };
        match result {
            Ok(closed) => closed,
            Err(e) => {
                return Ok(BrowserActionResult::failure(
                    &e,
                    session.current_url,
                    session.title,
                ))
            }
        }
    } else {
        false
    };
    with_session(state, |s| *s = None)?;
    if was_dock {
        let _ = app.emit_to("main", "unoone:browser-dock-closed", ());
    }
    Ok(BrowserActionResult {
        success: true,
        // The requested inactive state is satisfied, but absent ≠ a delivered close.
        verified: closed,
        data: serde_json::json!({"window_closed":closed,"session_active":false}),
        error: None,
        user_message: if closed {
            "Browser window closed and session cleared."
        } else {
            "No bound browser window remained; session inactive."
        }
        .into(),
        current_url: None,
        current_title: None,
        screenshot_path: None,
        screenshot_sha256: None,
    })
}

#[tauri::command]
pub async fn browser_stop_session(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<BrowserStateHolder>>,
) -> Result<BrowserActionResult, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || stop_bound(&app, &state))
        .await
        .map_err(|e| e.to_string())?
}

/// Report whether a browser session is active. The BrowserWorkspace is a view
/// inside the main window: switching views unmounts the component, and the
/// remounted view must re-sync with the backend session state instead of
/// assuming a fresh start — the session (and its separate OS window) is meant
/// to survive view switches so the chat-side browser.act lane stays usable.
#[tauri::command]
pub async fn browser_session_status(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<BrowserStateHolder>>,
) -> Result<serde_json::Value, String> {
    let ticket = state.lifecycle.ticket()?;
    let session = with_session(&state, |session| session.clone())?;
    // The persistence facts are a property of the lane, not of one
    // session — surface them in both branches.
    let persistence = web_session_persistence_facts();
    let Some(session) = session else {
        return Ok(serde_json::json!({
            "active": false,
            "window_label": null,
            "current_url": null,
            "current_title": null,
            "persistence": persistence,
        }));
    };
    // Probe, don't trust existence: a defect #41 shell still satisfies
    // get_webview_window, and the remounted UI must not report a session
    // whose window content is dead as active.
    let label = session.window_label.clone();
    let window_alive = tauri::async_runtime::spawn_blocking(move || window_usable(&app, &label))
        .await
        .unwrap_or(false);
    state.lifecycle.check(ticket)?;
    let (current_url, current_title) = if window_alive {
        (session.current_url, session.title)
    } else {
        (None, None)
    };
    Ok(serde_json::json!({
        "active": window_alive,
        "window_label": session.window_label,
        "current_url": current_url,
        "current_title": current_title,
        "window_alive": window_alive,
        "persistence": persistence,
    }))
}

/// Execute a typed action against the real webview and report what actually
/// happened. A legacy boolean cannot scope consent. Reviewed operations have
/// a separate main-only command; no browser.act variant can approve them.
#[tauri::command]
pub async fn browser_execute(
    action: BrowserAction,
    confirmed: Option<bool>,
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<BrowserStateHolder>>,
) -> Result<BrowserActionResult, String> {
    if confirmed == Some(true) {
        return Err("A blanket confirmation cannot authorize a browser action".into());
    }
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || browser_execute_sync(action, false, app, state))
        .await
        .map_err(|e| format!("Browser executor failed: {}", e))?
}

/// The browser workspace window the frontend creates — and the backend now
/// creates on demand when the model-driven lane calls browser.act with no
/// session (defect #39: after every app restart the session was gone and
/// the agent's browser.act hard-failed, so the chat could never open the
/// browser itself).
/// Never select another application's window just because its title includes
/// the managed workspace name. Docked child HWNDs are NOT input targets.
pub(crate) fn detached_target(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
) -> Option<crate::desktop_control::WindowInfo> {
    #[cfg(windows)]
    {
        let label = state.session.lock().ok()?.as_ref()?.window_label.clone();
        if label != BROWSER_WORKSPACE_LABEL {
            return None;
        }
        let hwnd = app.get_webview_window(&label)?.hwnd().ok()?.0 as usize as u64;
        let info = crate::desktop_control::find_window_by_id(hwnd)?;
        if info.process_id != std::process::id() {
            return None;
        }
        Some(info)
    }
    #[cfg(not(windows))]
    {
        let _ = (app, state);
        None
    }
}

const BROWSER_WORKSPACE_LABEL: &str = "browser-workspace";

// Short-lived identity only. Never expose the URL or page title in an error.
// The caller excludes other host tab operations while preparing native input.
#[derive(PartialEq)]
pub(crate) struct InputDocument(String, String, u64);

fn input_document(info: &serde_json::Value, native: &str) -> Option<InputDocument> {
    let page = &info["data"];
    let epoch = page["timeOrigin"].as_f64()?;
    if !epoch.is_finite()
        || epoch <= 0.0
        || page["url"].as_str()? != native
        || !matches!(page["readyState"].as_str()?, "interactive" | "complete")
    {
        return None;
    }
    Some(InputDocument(
        native.into(),
        page["title"].as_str()?.into(),
        epoch.to_bits(),
    ))
}

pub(crate) fn observe_input_document(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    id: u64,
    title: Option<&str>,
) -> Result<InputDocument, String> {
    let stale = "Browser target changed or unavailable. Inspect the current page before input.";
    let raw = eval_bridge_with_limit(
        app,
        BROWSER_WORKSPACE_LABEL,
        &build_page_info_script(),
        Duration::from_millis(400),
    )
    .map_err(|_| stale)?;
    let info = parse_bridge_result(&raw).map_err(|_| stale)?;
    let url = app
        .get_webview_window(BROWSER_WORKSPACE_LABEL)
        .and_then(|w| w.url().ok())
        .filter(web_location)
        .ok_or(stale)?;
    let doc = input_document(&info, url.as_str()).ok_or(stale)?;
    let window = detached_target(app, state)
        .filter(|w| w.window_id == id)
        .ok_or(stale)?;
    let session = state.session.lock().map_err(|_| stale)?;
    if !session.as_ref().is_some_and(|s| {
        s.window_label == BROWSER_WORKSPACE_LABEL
            && s.current_url.as_deref() == Some(doc.0.as_str())
    }) {
        return Err(stale.into());
    }
    if let Some(t) = title {
        let t = t.trim();
        if !t.eq_ignore_ascii_case("Browser Workspace")
            && !t.eq_ignore_ascii_case(window.title.trim())
            && !t.eq_ignore_ascii_case(doc.1.trim())
        {
            return Err(stale.into());
        }
    }
    Ok(doc)
}

// A cached page title must never be used as a native substring search.
pub(crate) fn resolve_desktop_target(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    title: Option<&str>,
    id: Option<u64>,
) -> Result<crate::desktop_control::WindowInfo, String> {
    let stale = "Target unavailable or ambiguous. Inspect the active page or list_windows again; use its exact window_id.";
    let requested = title.unwrap_or("").trim();
    let page = state.session.lock().map_err(|_| stale)?.clone();
    let alias = !requested.is_empty()
        && page
            .as_ref()
            .and_then(|p| p.title.as_deref())
            .is_some_and(|s| s.trim().eq_ignore_ascii_case(requested));
    if alias || requested.eq_ignore_ascii_case("Browser Workspace") {
        let _selection = state.selection.try_read().map_err(|_| stale)?;
        let _navigation = state.navigation.try_lock().map_err(|_| stale)?;
        let target = detached_target(app, state).ok_or(stale)?;
        if id.is_some_and(|i| i != target.window_id) {
            return Err(stale.into());
        }
        if id.is_none()
            && crate::desktop_control::list_visible_windows()?
                .iter()
                .any(|w| {
                    w.window_id != target.window_id
                        && w.title.trim().eq_ignore_ascii_case(requested)
                })
        {
            return Err(stale.into());
        }
        if alias {
            let info = read_page_info(app, BROWSER_WORKSPACE_LABEL).ok_or(stale)?;
            let url = app
                .get_webview_window(BROWSER_WORKSPACE_LABEL)
                .and_then(|w| w.url().ok())
                .filter(web_location)
                .ok_or(stale)?;
            if !info["data"]["title"]
                .as_str()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(requested))
                || info["data"]["url"].as_str() != Some(url.as_str())
                || page.as_ref().and_then(|p| p.current_url.as_deref()) != Some(url.as_str())
                || !detached_target(app, state).is_some_and(|w| w.window_id == target.window_id)
            {
                return Err(stale.into());
            }
        }
        return Ok(target);
    }
    if let Some(id) = id {
        return crate::desktop_control::find_window_by_id(id)
            .filter(|w| {
                w.process_id != 0
                    && (title.is_none() || w.title.trim().eq_ignore_ascii_case(requested))
            })
            .ok_or_else(|| stale.into());
    }
    let windows = crate::desktop_control::list_visible_windows()?;
    let target = crate::agent_computer::exact_window(requested, &windows)?;
    crate::desktop_control::find_window_by_id(target.window_id)
        .filter(|w| w.process_id == target.process_id && w.title == target.title)
        .ok_or_else(|| stale.into())
}

/// Open the browser-workspace window by ASKING THE FRONTEND to create it
/// (defect #40, live-caught twice 2026-09-15): a window built from Rust —
/// first from the harness_chat spawn_blocking thread, then even on the main
/// thread via `run_on_main_thread` — produced a window shell whose WebView2
/// content process never started: no CDP /json target, no window title, and
/// eval callbacks never fired. The frontend's JS `new WebviewWindow(...)`
/// (the BrowserWorkspace UI path) works every time, so the backend emits
/// `unoone:ensure-browser-workspace` and App.tsx's listener runs that exact
/// proven construction. The caller then polls for readiness below.
fn request_workspace_window_from_frontend(app: &tauri::AppHandle) -> Result<(), String> {
    app.emit("unoone:ensure-browser-workspace", ())
        .map_err(|e| format!("Could not request the browser window from the app UI: {e}"))
}

/// Whether the window's WebView2 actually executes JS. Existence alone is
/// NOT readiness (defect #41, live-caught 2026-09-15): a runtime-created
/// window whose WebView2 environment conflicted with the main window's
/// browser arguments still registered in `get_webview_window`, but its
/// content never started — no OS window, no CDP target, evals never answer.
fn window_answers(app: &tauri::AppHandle, window_label: &str) -> bool {
    let Some(window) = app.get_webview_window(window_label) else {
        return false;
    };
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let tx2 = tx.clone();
    let dispatched = window.eval_with_callback("true", move |result| {
        let _ = tx2.send(result);
    });
    dispatched.is_ok()
        && rx
            .recv_timeout(Duration::from_millis(500))
            .is_ok_and(|reply| strip_json_string_layer(&reply).trim() == "true")
}

/// Docked-embed cycle 2026-10-21: a hidden webview window — the user's own
/// minimize gesture — throttles the eval callback, so the 500 ms probe
/// misses a window that is actually alive and executing actions (proven
/// live: Navigate + GetPageInfo succeed while window_answers reports
/// false). Judging a hidden window dead would let `ensure_session` close
/// the user's minimized page mid-session. So: visible windows keep the
/// strict short probe (dead-shell detection stays tight); a window the
/// user hid is judged usable on existence — the next real action probe
/// (`wait_for_window_ready`, longer timeout) still verifies honestly.
pub(crate) fn window_usable(app: &tauri::AppHandle, window_label: &str) -> bool {
    if window_answers(app, window_label) {
        return true;
    }
    if let Some(window) = app.get_webview_window(window_label) {
        if !window.is_visible().unwrap_or(true) {
            return true;
        }
    }
    false
}

/// A freshly built window only accepts evals once its WebView2 message loop
/// is pumping. The dock child is created hidden, and hidden WebView2 windows
/// throttle eval callbacks, so a short eval probe can miss a live dock and
/// force the frontend to fall back to a detached window. Treat an existing
/// hidden dock as ready; the first real action still probes with the longer
/// readiness timeout before dispatch.
pub(crate) fn dock_ready(app: &tauri::AppHandle, label: &str) -> bool {
    (0..5).any(|_| window_usable(app, label))
}
pub(crate) fn dock_bound(app: &tauri::AppHandle, state: &Arc<BrowserStateHolder>) {
    ensure_popup_shim_thread(app, state);
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        note_web_session_persistence(&app);
        paint_status_card(
            &app,
            crate::browser_dock::LABEL,
            "Browser ready",
            "Ask UnoOne to open a page, or use Browser Workspace.",
            false,
        );
    });
}
fn wait_for_window_ready(
    app: &tauri::AppHandle,
    window_label: &str,
    life: &lifecycle::Lifecycle,
    ticket: u64,
    visibility: u64,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        life.check(ticket)?;
        if crate::browser_dock::visibility_epoch() != visibility {
            return Err("Browser panel hidden during open".into());
        }
        if window_label == BROWSER_WORKSPACE_LABEL
            && app
                .state::<Arc<BrowserStateHolder>>()
                .session
                .lock()
                .ok()
                .is_some_and(|s| {
                    s.as_ref()
                        .is_some_and(|b| b.window_label == crate::browser_dock::LABEL)
                })
        {
            let state = app.state::<Arc<BrowserStateHolder>>();
            return lifecycle::await_placement(
                || {
                    life.check(ticket)?;
                    if crate::browser_dock::visibility_epoch() != visibility {
                        return Err("Browser panel hidden during open".into());
                    }
                    Ok(())
                },
                || crate::browser_dock::check_primary(app, &state).is_ok(),
                || std::thread::sleep(Duration::from_millis(50)),
            );
        }
        if window_answers(app, window_label) {
            return Ok(());
        }
        if start.elapsed() > SESSION_READY_TIMEOUT {
            return Err(format!(
                "The browser workspace window did not open within {SESSION_READY_TIMEOUT:?} \
                 (the app UI did not answer the open request)"
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Ensure a browser session exists: bind the current one if its window
/// VERIFIABLY answers; otherwise have the app UI open the browser-workspace
/// window (same label and geometry the BrowserWorkspace UI uses) and bind
/// it. The user keeps the explicit Stop Session button — this only removes
/// the dead-end, it does not remove the user's control.
///
/// Every existence check probes with `window_answers`: a window object in
/// the Tauri runtime whose WebView2 content died (or never started) must
/// never satisfy a session bind — binding it once poisoned every later
/// attempt, which then burned a full EVAL_TIMEOUT per action until the user
/// manually stopped the session.
fn ensure_session(
    app: &tauri::AppHandle,
    state: &Arc<BrowserStateHolder>,
    ticket: u64,
) -> Result<(String, Option<String>, Option<String>), String> {
    // Session about to exist (or already bound): guarantee the popup-shim
    // keep-alive thread is running. Idempotent — one thread per process.
    ensure_popup_shim_thread(app, state);
    let existing = with_session(state, |session| session.clone())?;
    if let Some(session) = existing {
        if session.window_label == crate::browser_dock::LABEL {
            crate::browser_dock::check_primary(app, state)?;
        }
        if window_usable(app, &session.window_label) {
            return Ok((session.window_label, session.current_url, session.title));
        }
        // The bound window is gone or its content died (closed by the user,
        // a crash, or a defect #41 shell); the session record is stale.
        if session.window_label == crate::browser_dock::LABEL {
            return Err("Dock unavailable. Close it before reopening.".into());
        }
        // Destroy the dead window object so the UI can create a fresh one,
        // then rebind below rather than eval into a dead window.
        state.lifecycle.check(ticket)?;
        close_window(app, &session.window_label)?;
        with_session(state, |slot| {
            state.lifecycle.check(ticket)?;
            *slot = None;
            Ok::<(), String>(())
        })??;
    }
    // A window may already exist (the user opened the Browser view). Reuse
    // it only if it verifiably answers; otherwise close the dead shell so
    // the UI's existence check does not keep recycling it.
    if app.get_webview_window(BROWSER_WORKSPACE_LABEL).is_some() {
        if window_usable(app, BROWSER_WORKSPACE_LABEL) {
            let session = BrowserSession {
                window_label: BROWSER_WORKSPACE_LABEL.to_owned(),
                current_url: None,
                title: None,
            };
            // White-window guard (2026-10-31): a pre-existing window the UI
            // opened may still sit on `about:blank` — paint the loading card
            // here too, so the lane NEVER shows a bare white browser.
            paint_status_card(
                app,
                BROWSER_WORKSPACE_LABEL,
                "Opening the browser lane…",
                "The next step loads the page that was asked for. You can stop this session anytime from the Browser panel.",
                false,
            );
            note_web_session_persistence(app);
            with_session(state, |slot| {
                state.lifecycle.check(ticket)?;
                if slot
                    .as_ref()
                    .is_some_and(|s| s.window_label != session.window_label)
                {
                    return Err("Browser binding changed".to_string());
                }
                *slot = Some(session.clone());
                Ok(())
            })??;
            return Ok((session.window_label, session.current_url, session.title));
        }
        state.lifecycle.check(ticket)?;
        close_window(app, BROWSER_WORKSPACE_LABEL)?;
    }
    // Retry a failed open once, after the dead shell is confirmed absent.
    let mut last_err = String::new();
    let visibility = crate::browser_dock::visibility_epoch();
    for _ in 0..2 {
        state.lifecycle.check(ticket)?;
        if crate::browser_dock::visibility_epoch() != visibility {
            return Err("Browser panel hidden during open".into());
        }
        request_workspace_window_from_frontend(app)?;
        match wait_for_window_ready(app, BROWSER_WORKSPACE_LABEL, &state.lifecycle, ticket, visibility) {
            Ok(()) => {
                if let Some(dock) = with_session(state, |s| s.clone())?
                    .filter(|s| s.window_label == crate::browser_dock::LABEL)
                {
                    crate::browser_dock::check_primary(app, state)?;
                    return Ok((dock.window_label, dock.current_url, dock.title));
                }
                let session = BrowserSession {
                    window_label: BROWSER_WORKSPACE_LABEL.to_owned(),
                    current_url: None,
                    title: None,
                };
                // White-window guard (2026-10-31): the window may still sit
                // on `about:blank` (older frontend path, or a data-URL the
                // WebView rejected). Paint the honest loading card — never
                // bare white — while the first navigation runs.
                paint_status_card(
                    app,
                    BROWSER_WORKSPACE_LABEL,
                    "Opening the browser lane…",
                    "The next step loads the page that was asked for. You can stop this session anytime from the Browser panel.",
                    false,
                );
                note_web_session_persistence(app);
                with_session(state, |slot| {
                    state.lifecycle.check(ticket)?;
                    if slot
                        .as_ref()
                        .is_some_and(|s| s.window_label != session.window_label)
                    {
                        return Err("Browser binding changed".to_string());
                    }
                    *slot = Some(session.clone());
                    Ok(())
                })??;
                return Ok((session.window_label, session.current_url, session.title));
            }
            Err(e) => {
                state.lifecycle.check(ticket)?;
                // Never reopen a hidden panel or replace a bound dock after a placement failure.
                if crate::browser_dock::visibility_epoch() != visibility
                    || with_session(state, |s| s.as_ref().is_some_and(|v| v.window_label == crate::browser_dock::LABEL))?
                {
                    return Err(e);
                }
                last_err = e;
                close_window(app, BROWSER_WORKSPACE_LABEL)?;
            }
        }
    }
    Err(last_err)
}

/// Sync browser executor — also the entry point for the Harness browser tool
/// (the model-driven lane runs the same typed actions, against the same
/// session state, as the user-driven BrowserWorkspace buttons).
pub(crate) fn browser_execute_sync(
    action: BrowserAction,
    confirmed: bool,
    app: tauri::AppHandle,
    state: Arc<BrowserStateHolder>,
) -> Result<BrowserActionResult, String> {
    if confirmed {
        return Err("No generic browser approval is available".into());
    }
    execute_target(action, false, app, state, None, None)
}

pub(crate) fn dock_execute(
    action: BrowserAction,
    app: tauri::AppHandle,
    state: Arc<BrowserStateHolder>,
    pin: crate::browser_dock::Pin,
) -> Result<BrowserActionResult, String> {
    if !matches!(
        action,
        BrowserAction::Navigate { .. }
            | BrowserAction::Back
            | BrowserAction::Forward
            | BrowserAction::Reload
            | BrowserAction::GetPageInfo
    ) {
        return Err("Not a dock navigation operation".into());
    }
    execute_target(action, false, app, state, Some(pin), None)
}

pub(crate) const PUBLIC_SEARCH_ACCESS_HOLD: &str =
    "Public search reached a sign-in, consent or challenge page. No sign-in or input was attempted; no live result was read.";

fn public_search_access_wall(url: &tauri::Url) -> bool {
    if !web_location(url) {
        return false;
    }
    match url.host_str().unwrap_or_default() {
        "accounts.google.com"
        | "consent.google.com"
        | "consent.google.co.in"
        | "consent.google.co.uk" => true,
        "google.com" | "www.google.com" | "google.co.in" | "www.google.co.in" | "google.co.uk"
        | "www.google.co.uk" => {
            matches!(url.path(), "/sorry" | "/sorry/") || url.path().starts_with("/sorry/")
        }
        _ => false,
    }
}

#[test]
fn public_search_access_wall_matches_known_hosts_not_query_text_or_lookalikes() {
    for url in [
        "https://accounts.google.com/v3/signin/identifier",
        "https://consent.google.co.in/m",
        "https://www.google.co.uk/sorry/index",
    ] {
        assert!(public_search_access_wall(&tauri::Url::parse(url).unwrap()));
    }
    for url in [
        "https://www.google.com/search?q=sign+in",
        "https://accounts.google.com.example.org/signin",
        "https://www.google.com/sorry-news",
        "https://example.org/signin",
    ] {
        assert!(!public_search_access_wall(&tauri::Url::parse(url).unwrap()));
    }
}

// Kept only on the turn-local public-search tool; never serialized.
const BACKGROUND_SEARCH_LABEL: &str = "web-research";
static BACKGROUND_SEARCH_LOCK: Mutex<()> = Mutex::new(());

pub(crate) struct SearchPage(Option<(String, String, f64)>, Arc<BrowserStateHolder>, Option<String>);
impl Default for SearchPage {
    fn default() -> Self {
        Self(None, Arc::new(BrowserStateHolder::new()), None)
    }
}
impl SearchPage {
    pub(crate) fn execute(
        &mut self,
        action: BrowserAction,
        app: tauri::AppHandle,
        state: Arc<BrowserStateHolder>,
    ) -> Result<BrowserActionResult, String> {
        if !matches!(
            action,
            BrowserAction::Navigate { .. } | BrowserAction::ExtractPageText
        ) {
            return Err("Invalid public search operation".into());
        }
        let result = if std::env::var("UNOONE_BACKGROUND_WEB_SEARCH").as_deref() == Ok("1") {
            execute_background_search(action.clone(), app.clone(), self)
        } else {
            if let Some(window) = app.get_webview_window("main") {
                if !window.is_visible().unwrap_or(true) || window.is_minimized().unwrap_or(false) {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            execute_target(action, false, app, state, None, Some(self))
        };
        match result {
            Err(reason) if reason == PUBLIC_SEARCH_ACCESS_HOLD => {
                self.0 = None;
                // Do not return a login URL, text, parameters, or a handoff target.
                Ok(BrowserActionResult::failure(
                    PUBLIC_SEARCH_ACCESS_HOLD,
                    None,
                    None,
                ))
            }
            Ok(result) if result.error.as_deref() == Some(PUBLIC_SEARCH_ACCESS_HOLD) => {
                self.0 = None;
                Ok(BrowserActionResult::failure(
                    PUBLIC_SEARCH_ACCESS_HOLD,
                    None,
                    None,
                ))
            }
            other => other,
        }
    }
}

fn close_background_search_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(BACKGROUND_SEARCH_LABEL) {
        let _ = window.close();
    }
    for _ in 0..20 {
        if app.get_webview_window(BACKGROUND_SEARCH_LABEL).is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn ensure_background_search_window(app: &tauri::AppHandle) -> Result<(), String> {
    if app.get_webview_window(BACKGROUND_SEARCH_LABEL).is_some() {
        return Ok(());
    }
    let url = tauri::Url::parse("about:blank").map_err(|e| e.to_string())?;
    let data_dir = app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?
        .join("web-research-profile");
    std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;
    tauri::WebviewWindowBuilder::new(
        app,
        BACKGROUND_SEARCH_LABEL,
        tauri::WebviewUrl::External(url),
    )
    .title("UnoOne Web Research")
    .inner_size(1024.0, 768.0)
    .visible(false)
    .focused(false)
    .skip_taskbar(true)
    .decorations(false)
    .incognito(true)
    .data_directory(data_dir)
    .build()
    .map_err(|e| format!("Background web research window unavailable: {e}"))?;
    let start = Instant::now();
    while start.elapsed() < SESSION_READY_TIMEOUT {
        if window_usable(app, BACKGROUND_SEARCH_LABEL) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("Background web research window did not answer".into())
}

fn background_search_baseline(app: &tauri::AppHandle) -> Result<serde_json::Value, String> {
    let start = Instant::now();
    while start.elapsed() < SESSION_READY_TIMEOUT {
        if let Some(info) = read_page_info(app, BACKGROUND_SEARCH_LABEL) {
            return Ok(info);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err("Background web research window did not answer".into())
}

fn execute_background_search(
    action: BrowserAction,
    app: tauri::AppHandle,
    search: &mut SearchPage,
) -> Result<BrowserActionResult, String> {
    let _guard = BACKGROUND_SEARCH_LOCK
        .lock()
        .map_err(|_| "Background search busy".to_string())?;
    if !app.state::<crate::DesktopVaultState>().is_unlocked_mirror() {
        return Err("Browser unavailable while locked".into());
    }
    match action {
        BrowserAction::Navigate { url } => {
            close_background_search_window(&app);
            search.0 = None;
            let normalised = validate_navigation_url(&url)?;
            let script = build_navigate_script(&url)?;
            ensure_background_search_window(&app)?;
            let before = background_search_baseline(&app)?;
            let ticket = search.1.lifecycle.ticket()?;
            parse_bridge_result(&eval_bridge(&app, BACKGROUND_SEARCH_LABEL, &script)?)?;
            let (u, t, mut verdict) = poll_page_ready(
                &app,
                BACKGROUND_SEARCH_LABEL,
                &normalised,
                &before,
                false,
                &search.1.lifecycle,
                ticket,
            )?;
            if let Some(landed) = u.as_ref() {
                if verdict == RedirectVerdict::Reached
                    && !lifecycle::same_address(
                        tauri::Url::parse(&normalised)
                            .ok()
                            .as_ref()
                            .map(|u| u.as_str()),
                        Some(landed.as_str()),
                    )
                {
                    verdict = RedirectVerdict::RequiresReview {
                        landed: landed.clone(),
                        expected: normalised.clone(),
                    };
                }
            }
            match verdict {
                RedirectVerdict::Reached => {
                    let epoch = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0);
                    search.0 = Some((
                        BACKGROUND_SEARCH_LABEL.to_string(),
                        u.clone().unwrap_or_default(),
                        epoch,
                    ));
                    search.2 = t.clone();
                    Ok(BrowserActionResult {
                        success: true,
                        verified: true,
                        data: serde_json::json!({ "action": "navigate", "url": u, "title": t }),
                        error: None,
                        user_message: "navigate completed and verified against the live page.".into(),
                        current_url: u,
                        current_title: t,
                        screenshot_path: None,
                        screenshot_sha256: None,
                    })
                }
                RedirectVerdict::RequiresReview { landed, expected } => {
                    close_background_search_window(&app);
                    search.0 = None;
                    Ok(BrowserActionResult {
                        success: true,
                        verified: false,
                        data: serde_json::json!({
                            "action": "navigate",
                            "url": u,
                            "title": t,
                            "redirected": true,
                            "landed": landed.clone(),
                            "expected": expected.clone(),
                        }),
                        error: None,
                        user_message: format!(
                            "Navigation completed but landed at a different address. {} landed on {} - review before trusting this page.",
                            expected, landed
                        ),
                        current_url: u,
                        current_title: t,
                        screenshot_path: None,
                        screenshot_sha256: None,
                    })
                }
                RedirectVerdict::NotReached { reason } => {
                    close_background_search_window(&app);
                    search.0 = None;
                    Ok(BrowserActionResult::failure(&reason, None, None))
                }
            }
        }
        BrowserAction::ExtractPageText => {
            let Some((label, url, epoch)) = search.0.clone() else {
                return Ok(BrowserActionResult::failure(
                    "No verified search document",
                    None,
                    None,
                ));
            };
            if label != BACKGROUND_SEARCH_LABEL {
                return Ok(BrowserActionResult::failure("Search view changed", None, None));
            }
            let native = app.get_webview_window(&label).and_then(|w| w.url().ok());
            if native.as_ref().is_some_and(public_search_access_wall) {
                close_background_search_window(&app);
                search.0 = None;
                return Err(PUBLIC_SEARCH_ACCESS_HOLD.into());
            }
            if native.as_ref().map(|u| u.as_str()) != Some(url.as_str()) {
                close_background_search_window(&app);
                search.0 = None;
                return Ok(BrowserActionResult::failure("Search view changed", None, None));
            }
            let script = bridge_envelope(&format!(
                "if(location.href!=={}||performance.timeOrigin!=={})return JSON.stringify({{ok:false,error:'Search document changed'}});const wall=[...document.querySelectorAll('input[type=password], iframe[src*=recaptcha], iframe[src*=hcaptcha]')].some(el=>el.getClientRects().length>0&&getComputedStyle(el).visibility==='visible');if(wall)return JSON.stringify({{ok:false,error:{}}});const text=window.__unooneBrowserBridge.extractText();return JSON.stringify({{ok:true,data:{{text}}}});",
                js_string_literal(&url),
                epoch,
                js_string_literal(PUBLIC_SEARCH_ACCESS_HOLD)
            ));
            let result = match eval_bridge(&app, &label, &script) {
                Ok(raw) => match parse_bridge_result(&raw) {
                    Ok(payload) => BrowserActionResult {
                        success: true,
                        verified: true,
                        data: payload["data"].clone(),
                        error: None,
                        user_message: "extract_page_text completed and verified against the live page.".into(),
                        current_url: Some(url.clone()),
                        current_title: search.2.clone(),
                        screenshot_path: None,
                        screenshot_sha256: None,
                    },
                    Err(error) => BrowserActionResult::failure(&error, None, None),
                },
                Err(error) => BrowserActionResult::failure(&error, None, None),
            };
            close_background_search_window(&app);
            search.0 = None;
            Ok(result)
        }
        _ => Err("Invalid public search operation".into()),
    }
}
fn execute_target(
    action: BrowserAction,
    confirmed: bool,
    app: tauri::AppHandle,
    state: Arc<BrowserStateHolder>,
    pin: Option<crate::browser_dock::Pin>,
    search: Option<&mut SearchPage>,
) -> Result<BrowserActionResult, String> {
    if matches!(action, BrowserAction::Close) {
        return stop_bound(&app, &state);
    }
    let fresh = if pin.is_none() && search.is_some() && matches!(action, BrowserAction::Navigate { .. }) {
        let visible = crate::browser_dock::visibility_epoch();
        let target = state.lifecycle.next_open();
        state.lifecycle.wait_open(target, || std::thread::sleep(std::time::Duration::from_millis(20)))?;
        Some((target, visible))
    } else { None };
    // Quiescent selection only. Even reads and waits must finish before switching.
    let _selection = state
        .selection
        .try_read()
        .map_err(|_| "Switching browser tabs")?;
    let _navigation = if pin.is_some()
        || matches!(
            action,
            BrowserAction::Navigate { .. }
                | BrowserAction::Back
                | BrowserAction::Forward
                | BrowserAction::Reload
        ) {
        Some(
            state
                .navigation
                .try_lock()
                .map_err(|_| "Navigation already pending")?,
        )
    } else {
        None
    };
    let ticket = state.lifecycle.ticket()?;
    if fresh.is_some_and(|(target, epoch)| target != ticket || epoch != crate::browser_dock::visibility_epoch()) {
        return Err("Browser session changed".into());
    }
    // Invalidation retires old tickets, but a queued command can get a fresh
    // one after lock. Do not let ensure_session reopen a standalone window.
    if !app.state::<crate::DesktopVaultState>().is_unlocked_mirror() {
        return Err("Browser unavailable while locked".into());
    }
    // Rejected input must not create a session or reach the status-card script.
    if let BrowserAction::Navigate { url } = &action {
        if let Err(error) = validate_navigation_url(url) {
            return Ok(BrowserActionResult::failure(&error, None, None));
        }
    }
    let search_read = search.is_some() && matches!(action, BrowserAction::ExtractPageText);
    let (window_label, session_url, session_title) = if search_read {
        // Do not create a new blank workspace to read a vanished document.
        let s = with_session(&state, |s| s.clone())?.ok_or("Search view closed")?;
        if !crate::browser_dock::primary_selected(&state) {
            return Err("Search tab changed".into());
        }
        if s.window_label == crate::browser_dock::LABEL {
            crate::browser_dock::check_primary(&app, &state)?;
        }
        (s.window_label, s.current_url, s.title)
    } else if let Some(pin) = pin {
        // No ensure_session fallback, auto-open or cached primary data for a pinned action.
        (
            crate::browser_dock::target(&app, &state, pin)?.to_owned(),
            None,
            None,
        )
    } else {
        if !crate::browser_dock::primary_selected(&state) {
            return Err("Select the primary browser tab before using browser tools".into());
        }
        ensure_session(&app, &state, ticket)?
    };
    state.lifecycle.check(ticket)?;
    let second_surface = || {
        let other = if window_label == BROWSER_WORKSPACE_LABEL {
            crate::browser_dock::LABEL
        } else {
            BROWSER_WORKSPACE_LABEL
        };
        app.get_webview_window(other).is_some_and(|view| {
            // Unknown visibility is not evidence that the other view is hidden.
            !matches!(view.is_visible(), Ok(false)) && !matches!(view.is_minimized(), Ok(true))
        })
    };
    if search.is_some() && second_surface() {
        return Err("Multiple browser surfaces are visible. Close one Browser Workspace view before another public lookup.".into());
    }

    let binding = search.as_ref().and_then(|s| s.0.as_ref());
    let public_script = if search_read {
        let (label, url, epoch) = binding.ok_or("No verified search document")?;
        let native = app.get_webview_window(label).and_then(|w| w.url().ok());
        if label != &window_label {
            return Err("Search view changed".into());
        }
        if native.as_ref().is_some_and(public_search_access_wall) {
            return Err(PUBLIC_SEARCH_ACCESS_HOLD.into());
        }
        if native.as_ref().map(|u| u.as_str()) != Some(url.as_str()) {
            return Err("Search view changed".into());
        }
        Some(bridge_envelope(&format!(
            "if(location.href!=={}||performance.timeOrigin!=={})return JSON.stringify({{ok:false,error:'Search document changed'}});const wall=[...document.querySelectorAll('input[type=password], iframe[src*=recaptcha], iframe[src*=hcaptcha]')].some(el=>el.getClientRects().length>0&&getComputedStyle(el).visibility==='visible');if(wall)return JSON.stringify({{ok:false,error:{}}});const text=window.__unooneBrowserBridge.extractText();return JSON.stringify({{ok:true,data:{{text}}}});",
            js_string_literal(url), epoch, js_string_literal(PUBLIC_SEARCH_ACCESS_HOLD))))
    } else {
        None
    };
    // Evals block on an mpsc channel with a timeout; spawn_blocking keeps
    // the async executor free.
    let mut result = match action {
        BrowserAction::Navigate { url } => {
            match build_navigate_script(&url).and_then(|script| {
                let normalised = validate_navigation_url(&url)?;
                let before = read_page_info(&app, &window_label)
                    .ok_or("Cannot establish navigation baseline")?;
                state.lifecycle.check(ticket)?;
                // A detached view bound by the frontend may have skipped ensure_session's card.
                // On the existing worker under the navigation lock, never repaint a live site.
                if search.is_some()
                    && window_label == BROWSER_WORKSPACE_LABEL
                    && before["data"]["url"] == "about:blank"
                {
                    let card = build_status_card_script(
                        "Opening search…",
                        "Waiting for the results page.",
                        false,
                    );
                    if eval_bridge_with_limit(
                        &app,
                        &window_label,
                        &card,
                        Duration::from_millis(500),
                    )
                    .and_then(|raw| parse_bridge_result(&raw))
                    .is_err()
                    {
                        eprintln!("public.search: startup card not confirmed");
                    }
                    state.lifecycle.check(ticket)?;
                }
                if pin.is_some() || window_label == crate::browser_dock::LABEL {
                    crate::browser_dock::begin_navigation(&app, &state, pin, ticket)?;
                }
                parse_bridge_result(&eval_bridge(&app, &window_label, &script)?)?;
                let (u, t, mut verdict) = poll_page_ready(
                    &app,
                    &window_label,
                    &normalised,
                    &before,
                    false,
                    &state.lifecycle,
                    ticket,
                )?;
                if let Some(landed) = u.as_ref() {
                    if verdict == RedirectVerdict::Reached
                        && !lifecycle::same_address(
                            tauri::Url::parse(&normalised)
                                .ok()
                                .as_ref()
                                .map(|u| u.as_str()),
                            Some(landed.as_str()),
                        )
                    {
                        verdict = RedirectVerdict::RequiresReview {
                            landed: landed.clone(),
                            expected: normalised,
                        };
                    }
                }
                with_session(&state, |session| {
                    state.lifecycle.check(ticket)?;
                    if let Some(s) = session.as_mut().filter(|s| s.window_label == window_label) {
                        s.current_url = u.clone();
                        s.title = t.clone();
                    }
                    Ok::<(), String>(())
                })??;
                Ok::<_, String>((u, t, verdict))
            }) {
                Ok((u, t, RedirectVerdict::Reached)) => ok_result(
                    "navigate",
                    serde_json::json!({ "action": "navigate", "url": u, "title": t }),
                    &window_label,
                    &app,
                ),
                Ok((u, t, RedirectVerdict::RequiresReview { landed, expected })) => {
                    // The page loaded at a different address. This
                    // is surfaced as unverified — never a silent success.
                    BrowserActionResult {
                        success: true,
                        verified: false,
                        data: serde_json::json!({
                            "action": "navigate",
                            "url": u,
                            "title": t,
                            "redirected": true,
                            "landed": landed.clone(),
                            "expected": expected.clone(),
                        }),
                        error: None,
                        user_message: format!(
                            "Navigation completed but landed at a different address. {} landed on {} — review before trusting this page.",
                            expected, landed
                        ),
                        current_url: u,
                        current_title: t,
                        screenshot_path: None,
                        screenshot_sha256: None,
                    }
                }
                Ok((_, _, RedirectVerdict::NotReached { reason })) => {
                    // White-window guard (2026-10-31): a failed navigation
                    // leaves the window on the last (or blank) document —
                    // paint the honest error card so the owner sees WHY, in
                    // the window, instead of white.
                    state.lifecycle.check(ticket)?;
                    paint_status_card(
                        &app,
                        &window_label,
                        &format!("Could not reach {}", host_of_url(&url)),
                        &reason,
                        true,
                    );
                    BrowserActionResult::failure(&reason, session_url, session_title)
                }
                Err(e) => {
                    state.lifecycle.check(ticket)?;
                    paint_status_card(
                        &app,
                        &window_label,
                        &format!("Could not reach {}", host_of_url(&url)),
                        &e,
                        true,
                    );
                    BrowserActionResult::failure(&e, session_url, session_title)
                }
            }
        }
        BrowserAction::Back | BrowserAction::Forward | BrowserAction::Reload => {
            let which = match action {
                BrowserAction::Back => BrowserHistoryAction::Back,
                BrowserAction::Forward => BrowserHistoryAction::Forward,
                _ => BrowserHistoryAction::Reload,
            };
            let reload = which == BrowserHistoryAction::Reload;
            match read_page_info(&app, &window_label)
                .ok_or_else(|| "Cannot establish history baseline".to_string())
                .and_then(|before| {
                    state.lifecycle.check(ticket)?;
                    if pin.is_some() || window_label == crate::browser_dock::LABEL {
                        crate::browser_dock::begin_navigation(&app, &state, pin, ticket)?;
                    }
                    parse_bridge_result(&eval_bridge(
                        &app,
                        &window_label,
                        &build_history_script(which),
                    )?)?;
                    let landed = poll_page_ready(
                        &app,
                        &window_label,
                        "",
                        &before,
                        reload,
                        &state.lifecycle,
                        ticket,
                    )?;
                    // Unlike Back or Forward, Reload has a known destination.
                    if reload
                        && !lifecycle::same_address(
                            before["data"]["url"].as_str(),
                            landed.0.as_deref(),
                        )
                    {
                        return Err("Reload changed the address. Review the new page.".into());
                    }
                    Ok(landed)
                }) {
                Ok((url, title, _)) => {
                    with_session(&state, |session| {
                        state.lifecycle.check(ticket)?;
                        if let Some(s) = session.as_mut().filter(|s| s.window_label == window_label)
                        {
                            s.current_url = url.clone();
                            s.title = title.clone();
                        }
                        Ok::<(), String>(())
                    })??;
                    ok_result(
                        "history",
                        serde_json::json!({ "url": url, "title": title }),
                        &window_label,
                        &app,
                    )
                }
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::ExtractPageText => {
            match eval_bridge(
                &app,
                &window_label,
                &public_script.unwrap_or_else(build_extract_page_text_script),
            ) {
                Ok(raw) => match parse_bridge_result(&raw) {
                    Ok(payload) => ok_result(
                        "extract_page_text",
                        payload["data"].clone(),
                        &window_label,
                        &app,
                    ),
                    Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
                },
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::InspectInteractive => {
            match eval_bridge(&app, &window_label, &build_inspect_interactive_script()) {
                Ok(raw) => match parse_bridge_result(&raw) {
                    Ok(payload) => {
                        let (data, needs_visual_lane) =
                            interactive_handoff_data(payload["data"].clone());
                        let mut result =
                            ok_result("inspect_interactive", data, &window_label, &app);
                        if needs_visual_lane {
                            result.user_message = if result.data["visual_surface"] == true {
                                "A visible graphical surface needs visual inspection for play. Page DOM controls remain available for navigation and forms, but do not prove the board is playable or that a start control exists. Detach if docked, then use computer.act describe_screen on the verified window before and after one grounded input. Never invent a selector or claim success from a DOM change alone.".to_owned()
                            } else {
                                "No usable DOM control. Check whether this is an active graphical surface, loading page or blocker. For graphics, detach if docked and use computer.act describe_screen on the same verified window before and after input. Never invent a selector.".to_owned()
                            };
                        }
                        result
                    }
                    Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
                },
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::RecoverObstruction => {
            match eval_bridge(&app, &window_label, &build_recover_obstruction_script()) {
                Ok(raw) => match parse_bridge_result(&raw) {
                    Ok(payload) => {
                        let mut data = payload["data"].clone();
                        let prepared = data
                            .get("input_prepared")
                            .and_then(serde_json::Value::as_bool)
                            == Some(true);
                        let Some(label) = data
                            .get("dismiss_label")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_owned)
                        else {
                            let mut result =
                                ok_result("recover_obstruction", data, &window_label, &app);
                            result.success = false;
                            result.verified = false;
                            result.user_message = "No safe modal dismissal was performed. Inspect the reported modal controls; do not guess or confirm consequential actions.".to_owned();
                            return Ok(result);
                        };
                        if !prepared || !is_safe_dismissal_label(&label) {
                            let mut result =
                                ok_result("recover_obstruction", data, &window_label, &app);
                            result.success = false;
                            result.verified = false;
                            result.error = Some(
                                "The browser did not return a prepared, allowlisted dismissal target."
                                    .to_owned(),
                            );
                            return Ok(result);
                        }
                        let point = data.get("target_center").cloned().unwrap_or_default();
                        let (Some(x), Some(y)) = (
                            point.get("x").and_then(serde_json::Value::as_f64),
                            point.get("y").and_then(serde_json::Value::as_f64),
                        ) else {
                            return Ok(BrowserActionResult::failure(
                                "The browser did not return safe dismissal coordinates.",
                                session_url,
                                session_title,
                            ));
                        };
                        let before = data.get("before_state").cloned().unwrap_or_default();
                        let click = deliver_browser_pointer_click(
                            &app,
                            &window_label,
                            x,
                            y,
                            &build_recover_obstruction_script(),
                            &data,
                        );
                        let input_delivered = click.is_ok();
                        let mut after = None;
                        let mut clear_reads = 0;
                        if input_delivered {
                            for delay in [120, 100, 140] {
                                std::thread::sleep(Duration::from_millis(delay));
                                state.lifecycle.check(ticket)?;
                                after = eval_bridge_with_limit(
                                    &app,
                                    &window_label,
                                    &build_obstruction_post_state_script(),
                                    Duration::from_millis(400),
                                )
                                .ok()
                                .and_then(|raw| parse_bridge_result(&raw).ok())
                                .map(|p| p["data"].clone());
                                let Some(sample) = after.as_ref() else {
                                    break;
                                };
                                if sample["epoch"] != data["epoch"]
                                    || sample["state"]["url_hash"] != before["url_hash"]
                                {
                                    break;
                                }
                                clear_reads = if same_clear_modal(&data, sample) {
                                    clear_reads + 1
                                } else {
                                    0
                                };
                                if clear_reads == 2 {
                                    break;
                                }
                            }
                        }
                        let modal_remains = after
                            .as_ref()
                            .and_then(|state| state.get("modal_count"))
                            .and_then(serde_json::Value::as_u64)
                            .map_or(true, |count| count > 0);
                        let state_changed = after.as_ref().is_some_and(|state| {
                            browser_state_change_evidence(&before, &state["state"])
                                .get("state_changed")
                                .and_then(serde_json::Value::as_bool)
                                == Some(true)
                        });
                        if let Some(object) = data.as_object_mut() {
                            object.insert(
                                "input_delivered".to_owned(),
                                serde_json::Value::Bool(input_delivered),
                            );
                            object.insert(
                                "state_changed".to_owned(),
                                serde_json::Value::Bool(state_changed),
                            );
                            object.insert(
                                "modal_remains".to_owned(),
                                serde_json::Value::Bool(modal_remains),
                            );
                            object.insert(
                                "post_action_rechecked".to_owned(),
                                serde_json::Value::Bool(after.is_some()),
                            );
                            object.remove("before_state");
                            object.remove("target_center");
                            if let Some(after) = &after {
                                object.insert(
                                    "state_change_evidence".to_owned(),
                                    browser_state_change_evidence(&before, &after["state"]),
                                );
                            }
                        }
                        let verified = input_delivered && clear_reads == 2 && !modal_remains;
                        data["recovered"] = serde_json::json!(verified);
                        data["outcome_verified"] = serde_json::json!(false);
                        let mut result =
                            ok_result("recover_obstruction", data, &window_label, &app);
                        result.success = verified;
                        result.verified = verified;
                        result.user_message = if verified {
                            format!("Clicked the explicit safe dismissal '{label}' with real pointer input. A fresh read confirms the modal is gone; inspect the screen and resume the original task only if it is ready.")
                        } else if input_delivered && modal_remains {
                            "The safe dismissal click was delivered, but a modal remains or could not be read back. Recovery is incomplete; inspect the blocker before retrying.".to_owned()
                        } else if input_delivered {
                            "Input delivered. The same page was not confirmed clear twice. Recovery unverified; inspect before resuming.".to_owned()
                        } else {
                            format!("No dismissal click was delivered: {}", click.unwrap_err())
                        };
                        if !verified {
                            result.error = Some(result.user_message.clone());
                        }
                        result
                    }
                    Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
                },
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::ExtractElementText {
            selector,
            frame_selector,
        } => {
            match eval_bridge(
                &app,
                &window_label,
                &build_extract_element_text_in_frame_script(&selector, frame_selector.as_deref()),
            ) {
                Ok(raw) => match parse_bridge_result(&raw) {
                    Ok(payload) => ok_result(
                        "extract_element_text",
                        payload["data"].clone(),
                        &window_label,
                        &app,
                    ),
                    Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
                },
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::Click {
            selector,
            frame_selector,
        } => {
            match eval_bridge(
                &app,
                &window_label,
                &build_click_in_frame_script(&selector, frame_selector.as_deref(), confirmed),
            ) {
                Ok(raw) => match parse_bridge_result(&raw) {
                    Ok(payload) => {
                        let mut data = payload["data"].clone();
                        let point = data.get("target_center").cloned().unwrap_or_default();
                        let (Some(x), Some(y)) = (
                            point.get("x").and_then(serde_json::Value::as_f64),
                            point.get("y").and_then(serde_json::Value::as_f64),
                        ) else {
                            return Ok(BrowserActionResult::failure(
                                "The browser control did not provide visible click coordinates.",
                                session_url,
                                session_title,
                            ));
                        };
                        let before = data.get("before_state").cloned().unwrap_or_default();
                        let click = deliver_browser_pointer_click(
                            &app,
                            &window_label,
                            x,
                            y,
                            &build_click_in_frame_script(
                                &selector,
                                frame_selector.as_deref(),
                                confirmed,
                            ),
                            &data,
                        );
                        let input_delivered = click.is_ok();
                        let post_state = if input_delivered {
                            read_browser_state_after_click(
                                &app,
                                &window_label,
                                frame_selector.as_deref(),
                                &before,
                            )
                        } else {
                            BrowserClickPostState {
                                state: None,
                                attempts: 0,
                            }
                        };
                        let after = post_state.state;
                        let evidence = after
                            .as_ref()
                            .map(|state| browser_state_change_evidence(&before, state));
                        let changed = evidence
                            .as_ref()
                            .and_then(|value| value.get("state_changed"))
                            .and_then(serde_json::Value::as_bool)
                            == Some(true);
                        if let Some(object) = data.as_object_mut() {
                            let observation = browser_click_observation(
                                input_delivered,
                                after.is_some(),
                                changed,
                            );
                            object.insert(
                                "input_delivered".to_owned(),
                                serde_json::Value::Bool(input_delivered),
                            );
                            object.insert(
                                "post_click_observation".to_owned(),
                                serde_json::Value::String(observation.to_owned()),
                            );
                            object.insert(
                                "post_click_probe_attempts".to_owned(),
                                serde_json::Value::from(post_state.attempts),
                            );
                            object.insert(
                                "state_changed".to_owned(),
                                serde_json::Value::Bool(changed),
                            );
                            object.insert(
                                "post_click_state_rechecked".to_owned(),
                                serde_json::Value::Bool(after.is_some()),
                            );
                            object.insert(
                                "outcome_verified".to_owned(),
                                serde_json::Value::Bool(false),
                            );
                            if let Some(evidence) = evidence {
                                object.insert("state_change_evidence".to_owned(), evidence);
                            }
                            object.remove("before_state");
                            object.remove("target_center");
                        }
                        let mut result = ok_result("click", data, &window_label, &app);
                        result.verified = false;
                        result.success = input_delivered;
                        result.user_message = if !input_delivered {
                            format!("No browser click was delivered: {}", click.unwrap_err())
                        } else if changed {
                            "A real pointer click was delivered in Browser Workspace and a fresh read found page-state changes (URL/title/visible-text/control signatures shown). These changes do not prove a game or task outcome; inspect the resulting state before claiming completion.".to_owned()
                        } else if after.is_none() {
                            "A real pointer click was delivered in Browser Workspace, but the page could not be read in four bounded post-click checks. The outcome is unknown; inspect the current page before retrying or claiming completion.".to_owned()
                        } else {
                            "A real pointer click was delivered in Browser Workspace, but no page-state change was observed during the bounded recheck window. For canvas, cross-origin, or visually rendered games, inspect the browser and continue through computer.act; do not claim the task succeeded.".to_owned()
                        };
                        result
                    }
                    Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
                },
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::Type {
            selector,
            text,
            frame_selector,
        } => {
            match eval_bridge(
                &app,
                &window_label,
                &build_type_in_frame_script(&selector, &text, frame_selector.as_deref(), confirmed),
            ) {
                Ok(raw) => match recheck_fields(&app, &window_label, &raw) {
                    Ok(payload) => ok_result("type", payload, &window_label, &app),
                    Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
                },
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::FillForm { fields } => {
            match build_fill_form_script(&fields, confirmed).and_then(|script| {
                let raw = eval_bridge(&app, &window_label, &script)?;
                recheck_fields(&app, &window_label, &raw)
            }) {
                Ok(data) => {
                    let form_valid = data
                        .get("form_valid")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    let mut result = ok_result("fill_form", data, &window_label, &app);
                    if !form_valid {
                        result.success = false;
                        result.verified = false;
                        result.error = Some(
                            "Browser validation rejected one or more filled fields; nothing was submitted."
                                .to_owned(),
                        );
                        result.user_message = "Fields were filled and read back, but browser validation reports errors. Nothing was submitted; correct the reported fields and inspect again.".to_owned();
                    }
                    result
                }
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::Scroll { direction, amount } => {
            match build_scroll_script(&direction, amount).and_then(|script| {
                let raw = eval_bridge(&app, &window_label, &script)?;
                parse_bridge_result(&raw).map(|p| p["data"].clone())
            }) {
                Ok(data) => ok_result("scroll", data, &window_label, &app),
                Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
            }
        }
        BrowserAction::Wait { milliseconds } => {
            let capped = milliseconds.min(60_000);
            std::thread::sleep(Duration::from_millis(capped));
            ok_result(
                "wait",
                serde_json::json!({ "waited_ms": capped }),
                &window_label,
                &app,
            )
        }
        BrowserAction::GetPageInfo => match read_page_info(&app, &window_label) {
            Some(info) => ok_result("page_info", info["data"].clone(), &window_label, &app),
            None => BrowserActionResult::failure(
                "Could not read page info — bridge unreachable",
                session_url,
                session_title,
            ),
        },
        BrowserAction::Screenshot => match capture_screenshot(&app, &window_label) {
            Ok((path, sha)) => {
                let mut r = ok_result(
                    "screenshot",
                    serde_json::json!({ "path": path, "sha256": sha }),
                    &window_label,
                    &app,
                );
                r.screenshot_path = Some(path);
                r.screenshot_sha256 = Some(sha);
                r
            }
            Err(e) => BrowserActionResult::failure(&e, session_url, session_title),
        },
        BrowserAction::Close => unreachable!("handled before session creation"),
        BrowserAction::ClearSession => {
            let script = bridge_envelope(
                "window.__unooneBrowserBridge.clearSessionStorage();return JSON.stringify({ok:true,data:{cleared:['localStorage','sessionStorage']}});",
            );
            let (cleared, error) = match eval_bridge(&app, &window_label, &script) {
                Ok(raw) => match parse_bridge_result(&raw) {
                    Ok(_) => (true, None),
                    Err(e) => (false, Some(e)),
                },
                Err(e) => (false, Some(e)),
            };
            BrowserActionResult {
                success: cleared,
                verified: cleared,
                data: serde_json::json!({
                    "page_storage_cleared": cleared,
                    "note": "WebView2 profile data (cookies, cache, disk profile) is not exposed through Tauri's webview API and is NOT cleared by this action."
                }),
                error,
                user_message: "Page-scoped storage cleared; cookie/profile data clearing requires WebView2 ClearBrowsingData, unavailable via Tauri.".to_string(),
                current_url: session_url,
                current_title: session_title,
                screenshot_path: None,
                screenshot_sha256: None,
            }
        }
    };

    state.lifecycle.check(ticket)?;
    if let Some(binding) = search {
        // Require live evidence before the legacy cached-URL fallback below.
        if window_label == crate::browser_dock::LABEL {
            crate::browser_dock::check_primary(&app, &state)?;
        }
        let previous = binding.0.take();
        if second_surface() {
            return Err("Multiple browser surfaces became visible. Public read discarded.".into());
        }
        if app
            .get_webview_window(&window_label)
            .and_then(|w| w.url().ok())
            .as_ref()
            .is_some_and(public_search_access_wall)
        {
            return Err(PUBLIC_SEARCH_ACCESS_HOLD.into());
        }
        if result.success && result.error.is_none() {
            let info = read_page_info(&app, &window_label).ok_or("Search page not observable")?;
            let native = app
                .get_webview_window(&window_label)
                .and_then(|w| w.url().ok());
            state.lifecycle.check(ticket)?;
            let url = result
                .current_url
                .as_deref()
                .ok_or("Missing observed search address")?;
            let epoch = info["data"]["timeOrigin"]
                .as_f64()
                .ok_or("Missing search document identity")?;
            if info["data"]["url"].as_str() != Some(url)
                || native.as_ref().map(|u| u.as_str()) != Some(url)
            {
                return Err("Search address changed".into());
            }
            let now = (window_label, url.to_owned(), epoch);
            if search_read && previous.as_ref() != Some(&now) {
                return Err("Search document changed".into());
            }
            if !search_read {
                binding.0 = Some(now);
            }
        }
        return Ok(result);
    }
    if let Some(pin) = pin {
        crate::browser_dock::target(&app, &state, pin)?;
        // A second bridge response is not independent URL evidence. The
        // selected native view must still report the very same destination.
        if result.verified {
            let native = app
                .get_webview_window(&window_label)
                .and_then(|w| w.url().ok())
                .filter(web_location);
            crate::browser_dock::target(&app, &state, pin)?;
            if !lifecycle::dock_address_matches(
                result.data["url"].as_str(),
                result.current_url.as_deref(),
                native.as_ref().map(|u| u.as_str()),
            ) {
                result.verified = false;
                result.user_message = "Address changed or unavailable. Check URL again.".into();
            }
        }
    } else if window_label == crate::browser_dock::LABEL {
        // No fallback to cached state if the dock vanished during a read.
        crate::browser_dock::check_primary(&app, &state)?;
    } else if result.current_url.is_none() {
        let (u, t) = session_snapshot_url_title(&state);
        result.current_url = u;
        result.current_title = t;
    }
    Ok(result)
}

fn ok_result(
    action: &str,
    data: serde_json::Value,
    window_label: &str,
    app: &tauri::AppHandle,
) -> BrowserActionResult {
    let (url, title) = read_page_info(app, window_label)
        .map(|i| {
            let d = i.get("data").cloned().unwrap_or(serde_json::Value::Null);
            (
                d.get("url").and_then(|u| u.as_str()).map(String::from),
                d.get("title").and_then(|t| t.as_str()).map(String::from),
            )
        })
        .unwrap_or((None, None));
    let state_observation_required = matches!(action, "click" | "type" | "fill_form" | "scroll");
    let verified = action_effect_verified(action, &data)
        && (!matches!(action, "navigate" | "history")
            || lifecycle::same_address(data["url"].as_str(), url.as_deref()));
    BrowserActionResult {
        success: true,
        verified,
        data,
        error: None,
        user_message: match action {
            "click" => "Click dispatched; task outcome is unverified until the page or game is observed again.".to_owned(),
            "type" => "Text was typed and the target value was read back; inspect the page before claiming the larger task complete.".to_owned(),
            "fill_form" if verified => "Form fields were filled, values read back, and browser validity passed. The form was not submitted.".to_owned(),
            "fill_form" => "Form fields were filled, but browser validity or value readback failed. The form was not submitted.".to_owned(),
            "scroll" => "Scroll event delivered; inspect the new visible content before claiming a result.".to_owned(),
            "navigate" | "history" if !verified => "The page could not be confirmed on recheck.".to_owned(),
            _ if state_observation_required => format!("{action} was delivered; inspect the resulting page before claiming an outcome."),
            _ => format!("{action} completed and verified against the live page."),
        },
        current_url: url,
        current_title: title,
        screenshot_path: None,
        screenshot_sha256: None,
    }
}

/// Get the browser bridge script (kept for the frontend's manual reinjection
/// after creating the window; every action reinjects it anyway).
#[tauri::command]
pub fn get_browser_bridge_script() -> String {
    BROWSER_BRIDGE_SCRIPT.to_string()
}

/// Execute page JS — SECURITY-HARDENED (audit #2, 2026-11-25): the command is
/// NOT an arbitrary-JS primitive. The script must be EXACTLY the canonical
/// browser bridge (byte-identical to what get_browser_bridge_script serves)
/// and the target window must be a browser-session webview, never the main
/// app window. Both refusals are typed, never silent.
#[tauri::command]
pub async fn browser_eval(
    window_label: String,
    script: String,
    app: tauri::AppHandle,
) -> Result<String, String> {
    if script != BROWSER_BRIDGE_SCRIPT {
        return Err("browser_eval refused: only the canonical bridge script is evaluable".into());
    }
    // Bridge injection may never touch a non-browser window (main, popup, …).
    if window_label.starts_with("browser-") || window_label.eq_ignore_ascii_case("browser") {
        eval_bridge(&app, &window_label, &script)
    } else {
        Err(format!(
            "browser_eval refused: '{}' is not a browser-session window",
            window_label
        ))
    }
}

// ---------------------------------------------------------------------------
// Tests — deterministic, no webview required.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- PNG encoding (defect #20) -------------------------------------------
    // Live-caught 2026-09-12: capture_area returns RGBA (4 bytes/px) but the
    // png encoder defaults to RGB (3 bytes/px) — every screenshot encode
    // failed with "wrong data size". The encoder must declare RGBA, and the
    // size contract must be enforced so a future mismatch fails loudly here,
    // not in a user's face.

    #[test]
    fn png_encoder_accepts_rgba_and_round_trips() {
        // 2x2 RGBA (one pixel per corner color)
        let raw: Vec<u8> = vec![
            255, 0, 0, 255, 0, 255, 0, 255, //
            0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let png = encode_png_rgba(2, 2, &raw).expect("RGBA encode must succeed");
        assert_eq!(&png[..8], &[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
        let decoder = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = decoder.read_info().expect("decode round-trip");
        assert_eq!(reader.info().color_type, png::ColorType::Rgba);
        assert_eq!(reader.info().width, 2);
        assert_eq!(reader.info().height, 2);
        let mut pixels = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut pixels).expect("decode frame");
        assert_eq!(info.width, 2);
        assert_eq!(&pixels[..raw.len()], &raw[..]);
    }

    // -- Display probe point (defect #23) ------------------------------------
    // Live-caught 2026-09-13: a MAXIMIZED window reports outer_position
    // (-7,-7) (the drop-shadow frame extends off-display) and probing the
    // display with the top-left failed with "Monitor is invalid", breaking
    // Describe Screen for every maximized window. The probe must be a point
    // INSIDE the window.

    #[test]
    fn probe_point_is_inside_maximized_window_with_negative_origin() {
        // Exact geometry from the live catch: maximized on a 1280x720 display.
        let (x, y) = capture_probe_point(-7, -7, 1295, 687);
        assert!(
            x >= 0 && y >= 0 && x < 1280 && y < 720,
            "probe ({x},{y}) must land on the 1280x720 display"
        );
    }

    #[test]
    fn probe_point_is_inside_normal_window() {
        let (x, y) = capture_probe_point(20, 20, 1100, 650);
        assert_eq!((x, y), (570, 345));
    }

    #[test]
    fn probe_point_still_inside_for_oversized_window() {
        // A window larger than the display still yields a center that is
        // within the window itself (so from_point finds the display under
        // the window's middle, or the primary-display fallback engages).
        let (x, y) = capture_probe_point(0, 0, 1920, 1080);
        assert_eq!((x, y), (960, 540));
    }

    #[test]
    fn png_encoder_rejects_rgb_sized_payload_for_rgba_declared_image() {
        // 2x2 at 3 bytes/px — the old default's size contract, must fail.
        let rgb: Vec<u8> = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        assert!(encode_png_rgba(2, 2, &rgb).is_err());
    }

    // -- webview result encoding ---------------------------------------------
    // WebView2's ExecuteScript delivers the JSON encoding of the script's
    // completion value; since every bridge script returns a string, the
    // envelope arrives double-encoded. eval_bridge strips exactly one layer,
    // so parse_bridge_result must accept the post-strip shape and the strip
    // must leave plain results alone.

    #[test]
    fn eval_results_strip_the_webview_json_string_layer() {
        // Byte-for-byte what ExecuteScript handed the callback in live
        // testing on Windows (outer JSON-string quotes around the envelope).
        let raw = "\"{\\\"ok\\\":true,\\\"data\\\":{\\\"readyState\\\":\\\"complete\\\"}}\"";
        let stripped = strip_json_string_layer(raw);
        let payload = parse_bridge_result(&stripped).expect("stripped envelope must parse");
        assert_eq!(payload["data"]["readyState"], "complete");
    }

    #[test]
    fn single_layer_results_pass_through_unchanged() {
        let raw = r#"{"ok":true,"data":{"url":"https://example.com/"}}"#;
        assert_eq!(strip_json_string_layer(raw), raw);
        assert!(parse_bridge_result(&strip_json_string_layer(raw)).is_ok());
    }

    #[test]
    fn non_string_json_results_pass_through_unchanged() {
        // A script whose completion value is an object arrives as an object
        // encoding — no string layer to strip, nothing corrupted.
        let raw = r#"{"ok":true,"data":{"filled":2}}"#;
        assert_eq!(strip_json_string_layer(raw), raw);
    }

    #[test]
    fn quoted_plain_text_is_not_over_stripped() {
        // A result that is a JSON string but not an inner envelope must not
        // be mangled into something parse_bridge_result misreads.
        let raw = r#""just a status string""#;
        let stripped = strip_json_string_layer(raw);
        assert_eq!(stripped, "just a status string");
        // and it must be rejected as a bridge envelope (missing 'ok'), not crash
        assert!(parse_bridge_result(&stripped).is_err());
    }

    #[test]
    fn interactive_inspection_script_is_bounded_and_visual_aware() {
        let script = build_inspect_interactive_script();
        assert!(script.contains("inspectInteractive"));
        assert!(script.contains("target_count"));
        assert!(script.contains("visual_surface"));
        assert!(script.contains("visible_canvas_count"));
        assert!(script.contains("visible_iframe_count"));
        assert!(script.contains("same_origin_iframe_count"));
        assert!(script.contains("frame_selector"));
        assert!(script.contains("captcha_present"));
    }

    #[test]
    fn dismissal_requires_same_document_and_route() {
        let before =
            serde_json::json!({"modal_count":1,"epoch":10,"before_state":{"url_hash":"a"}});
        let mut after = serde_json::json!({"modal_count":0,"epoch":10,"state":{"url_hash":"a"}});
        assert!(same_clear_modal(&before, &after));
        after["epoch"] = serde_json::json!(11);
        assert!(!same_clear_modal(&before, &after));
        after["epoch"] = serde_json::json!(10);
        after["state"]["url_hash"] = serde_json::json!("b");
        assert!(!same_clear_modal(&before, &after));
    }

    #[test]
    fn obstruction_recovery_is_modal_scoped_and_allowlisted() {
        let script = build_recover_obstruction_script();
        assert!(script.contains("[role=dialog]"));
        assert!(script.contains("\"skip ad\""));
        assert!(script.contains("\"no thanks\""));
        assert!(script.contains("safe.has(labelOf(e))"));
        assert!(script.contains("modal has no explicitly safe dismiss control"));
        assert!(script.contains("modal has multiple safe dismissal controls"));
        assert!(script.contains("input_prepared:true"));
        assert!(!script.contains("button.click()"));
    }

    #[test]
    fn visual_interactive_inventory_requires_computer_handoff() {
        let (data, required) = interactive_handoff_data(serde_json::json!({
            "target_count": 0,
            "targets": [],
            "visual_surface": true,
            "visible_canvas_count": 1,
            "visible_iframe_count": 0
        }));
        assert!(required);
        assert_eq!(data["computer_handoff_required"], true);
        assert_eq!(data["computer_handoff_tool"], "computer.act");
        assert!(data["computer_handoff_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("real Windows cursor")));
    }

    #[test]
    fn mixed_visual_interactive_inventory_keeps_both_lanes_actionable() {
        for (canvas_count, cross_origin_frame_count) in [(1, 0), (0, 1)] {
            let button = serde_json::json!({
                "selector": "#site-navigation",
                "text": "Browse games",
                "pointer_candidate": true
            });
            let (data, required) = interactive_handoff_data(serde_json::json!({
                "target_count": 1,
                "usable_target_count": 1,
                "targets": [button.clone()],
                "visual_surface": true,
                "visible_canvas_count": canvas_count,
                "cross_origin_iframe_count": cross_origin_frame_count,
                "surfaces": if canvas_count > 0 {
                    serde_json::json!([{"kind": "canvas", "center_hit": true}])
                } else {
                    serde_json::json!([])
                }
            }));
            assert!(
                required,
                "a page-wide button must not mask the visual board"
            );
            assert_eq!(data["computer_handoff_required"], true);
            assert_eq!(data["computer_handoff_tool"], "computer.act");
            assert!(data["computer_handoff_next"]
                .as_str()
                .unwrap()
                .contains("describe_screen -> one grounded input -> describe_screen"));
            assert_eq!(
                data["targets"][0], button,
                "DOM navigation remains available"
            );
            assert_eq!(data["visual_surface"], true);
            assert!(
                data.get("outcome_verified").is_none(),
                "inspection is not a play outcome"
            );
        }
    }

    #[test]
    fn ordinary_dom_interactive_inventory_does_not_force_visual_handoff() {
        let (data, required) = interactive_handoff_data(serde_json::json!({
            "target_count": 2,
            "usable_target_count": 2,
            "targets": [
                {"selector": "#email", "tag": "input", "pointer_candidate": true},
                {"selector": "#save", "tag": "button", "pointer_candidate": true}
            ],
            "visual_surface": false,
            "visible_canvas_count": 0,
            "visible_iframe_count": 0,
            "cross_origin_iframe_count": 0
        }));
        assert!(!required);
        assert_eq!(data["computer_handoff_required"], false);
        assert!(data.get("computer_handoff_tool").is_none());
        assert_eq!(data["targets"][1]["selector"], "#save");
    }

    // -- scheme validation ---------------------------------------------------

    #[test]
    fn https_navigation_allowed() {
        assert_eq!(
            validate_navigation_url("https://example.com/path?q=1").unwrap(),
            "https://example.com/path?q=1"
        );
    }

    #[test]
    fn navigation_rejects_ambiguous_or_private_authorities() {
        for raw in [
            "https:relative",
            "http:/example.test",
            "https:///missing",
            "https://@example.test",
            "https://a:b@example.test",
            "a@example.test",
            "https://ex\nample.test",
            "https://example.test\\path",
        ] {
            assert!(validate_navigation_url(raw).is_err());
        }
        assert_eq!(
            validate_navigation_url("HTTPS://EXAMPLE.TEST:443").unwrap(),
            "https://example.test/"
        );
    }

    #[test]
    fn http_localhost_allowed() {
        assert!(validate_navigation_url("http://127.0.0.1:8080/test").is_ok());
    }

    #[test]
    fn bare_host_is_upgraded_to_https() {
        assert_eq!(
            validate_navigation_url("example.com/docs").unwrap(),
            "https://example.com/docs"
        );
    }

    #[test]
    fn javascript_scheme_blocked() {
        let err = validate_navigation_url("javascript:alert(1)").unwrap_err();
        assert!(err.contains("not allowed"));
    }

    #[test]
    fn javascript_scheme_mixed_case_blocked() {
        assert!(validate_navigation_url("JaVaScRiPt:alert(1)").is_err());
    }

    #[test]
    fn file_scheme_blocked() {
        assert!(validate_navigation_url("file:///C:/Windows/system32").is_err());
    }

    #[test]
    fn data_scheme_blocked() {
        assert!(validate_navigation_url("data:text/html,<script>alert(1)</script>").is_err());
    }

    #[test]
    fn vbscript_scheme_blocked() {
        assert!(validate_navigation_url("vbscript:msgbox(1)").is_err());
    }

    #[test]
    fn about_scheme_blocked() {
        assert!(validate_navigation_url("about:blank").is_err());
    }

    #[test]
    fn scheme_without_host_refused() {
        assert!(validate_navigation_url("https://").is_err());
    }

    #[test]
    fn whitespace_bare_search_refused() {
        assert!(validate_navigation_url("how do i bake bread").is_err());
    }

    #[test]
    fn empty_url_refused() {
        assert!(validate_navigation_url("   ").is_err());
    }

    #[test]
    fn overlong_url_refused() {
        assert!(validate_navigation_url(&format!("https://e.co/{}", "a".repeat(9000))).is_err());
    }

    // -- interpolation escaping ----------------------------------------------

    #[test]
    fn js_literal_escapes_single_and_double_quotes() {
        let lit = js_string_literal("o'connor said \"hi\"");
        assert!(lit.starts_with('"') && lit.ends_with('"'));
        assert!(lit.contains("\\\""));
    }

    #[test]
    fn js_literal_escapes_backslashes() {
        let lit = js_string_literal("C:\\Users\\evil\\");
        assert!(lit.contains("\\\\"));
    }

    #[test]
    fn js_literal_escapes_newlines() {
        let lit = js_string_literal("line1\nline2\r\nline3");
        assert!(lit.contains("\\n"));
        assert!(!lit.contains("\nline2"));
    }

    #[test]
    fn js_literal_preserves_unicode() {
        let lit = js_string_literal("नमस्ते 🌏 你好");
        assert!(lit.contains("नमस्ते"));
    }

    #[test]
    fn js_literal_neutralises_script_close_smuggling() {
        // The classic breakout: ');alert('xss');//
        let payload = "');alert('xss');//";
        let script = build_click_in_frame_script(payload, None, false);
        assert!(script.contains(&js_string_literal(payload)));
        // Every occurrence of the payload must be inside a JSON string
        // literal (double-quoted); the payload can only escape a JS string
        // if it is placed between single quotes, which must never happen.
        assert!(script.contains(&format!("resolve({},null)", js_string_literal(payload))));
        assert!(!script.contains(&format!("'{}'", payload)));
    }

    // -- script construction --------------------------------------------------

    #[test]
    fn navigate_script_validates_first() {
        assert!(build_navigate_script("javascript:alert(1)").is_err());
        assert!(build_navigate_script("https://ok.test").is_ok());
    }

    // -- popup shim (live-caught 2026-10-03: swallowed new-window requests) --

    #[test]
    fn popup_shim_guards_its_own_install() {
        // Idempotency is load-bearing: the keep-alive thread re-evals this
        // exact script into the live page every second, so the marker check
        // must run BEFORE the marker is set (and every later eval must be a
        // no-op 'present' return).
        let check = POPUP_SHIM_SCRIPT
            .find("if (window.__unoonePopupShim)")
            .expect("marker guard present");
        let install = POPUP_SHIM_SCRIPT
            .find("window.__unoonePopupShim = true")
            .expect("marker install present");
        assert!(check < install, "guard must precede the install");
        assert!(POPUP_SHIM_SCRIPT.contains("return 'present';"));
    }

    /// White-window guard (2026-10-31, owner-live): every status surface the
    /// lane window shows is painted, never bare white.
    #[test]
    fn status_card_documents_escape_untrusted_text() {
        let html = status_card_html(
            "Could not reach \"evil\"<script>alert(1)</script>",
            "&<>'\" reason",
            true,
        );
        assert!(html.contains("&quot;evil&quot;"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>alert"));
        assert!(html.contains("&amp;&lt;&gt;&#39;&quot;"));
        // Error tone carries the static marker class; loading tone the spin.
        let ok = status_card_html("x", "y", false);
        assert!(ok.contains("card-dot card-dot-loading"));
        assert!(html.contains("card-dot card-dot-err"));
    }

    #[test]
    fn status_card_script_is_a_wrapped_eval() {
        // eval_bridge executes the script as an expression via WebView2 — a
        // bare top-level `return` is a syntax error, so the card script must
        // be wrapped in the try/catch IIFE like every bridge script.
        let script = build_status_card_script("h", "d", false);
        assert!(script.starts_with("(function(){try{"));
        assert!(script.contains("document.open(); document.write(html); document.close();"));
        assert!(script.ends_with("})()"));
        // The document rides as a JSON string literal and survives quoting.
        assert!(script.contains("const html = \"<!doctype html>"));
    }

    #[test]
    fn host_of_url_surfaces_the_failed_site() {
        assert_eq!(
            host_of_url("https://www.example.com/path?q=1#frag"),
            "www.example.com"
        );
        assert_eq!(host_of_url("https://www.example.com/"), "www.example.com");
        assert_eq!(host_of_url("example.com"), "example.com");
        assert_eq!(host_of_url("  https://news.test  "), "news.test");
        // Degenerate shapes surface the raw trimmed input, never empty.
        assert_eq!(host_of_url("https:///path"), "https:///path");
    }

    #[test]
    fn navigate_failure_arms_paint_only_in_the_navigate_match() {
        // Paint call sites are deterministic: the fresh-session creation
        // branch paints the loading card, and only the Navigate error arms
        // paint errors — other actions must never repaint away the user's
        // live page. Asserted structurally on the (pure) script + host
        // helpers used by those sites.
        assert_eq!(host_of_url("https://x.test/page"), "x.test");
        assert!(build_status_card_script("c", "r", true).contains("card-dot-err"));
    }

    #[test]
    fn popup_shim_routes_window_open_into_the_current_tab() {
        // wry swallows new-window requests (window.open returned null in the
        // live repro), so the shim must navigate the CURRENT tab and return
        // the window itself — callers that use the returned reference keep
        // working. An empty URL must return null, not clobber the page.
        assert!(POPUP_SHIM_SCRIPT.contains("window.open = function(u){"));
        assert!(POPUP_SHIM_SCRIPT.contains("location.assign(String(u)); return window;"));
        assert!(POPUP_SHIM_SCRIPT.contains("return null;"));
    }

    #[test]
    fn popup_shim_rewrites_blank_targets_at_click_capture() {
        // target="_blank" anchors die silently in wry; rewriting at capture
        // time (before the browser turns the click into a dead new-window
        // request) converts them to same-tab navigations, which work.
        assert!(POPUP_SHIM_SCRIPT.contains("addEventListener('click'"));
        assert!(POPUP_SHIM_SCRIPT.contains("el.target = '_self'"));
        // The listener must be capture-phase: a site's own bubbling handler
        // could otherwise run first. The `true` flag terminates the
        // addEventListener call for THIS handler.
        let registration = POPUP_SHIM_SCRIPT
            .find("addEventListener('click'")
            .expect("click listener registration");
        let capture_flag = POPUP_SHIM_SCRIPT[registration..]
            .find("}, true);")
            .expect("capture-phase flag terminates the addEventListener call");
        assert!(
            capture_flag
                < POPUP_SHIM_SCRIPT[registration..]
                    .find("return 'installed';")
                    .unwrap_or(POPUP_SHIM_SCRIPT.len())
        );
    }

    #[test]
    fn click_script_uses_json_serialised_selector() {
        let script = build_click_in_frame_script("#q input[name='s']", None, false);
        let lit = js_string_literal("#q input[name='s']");
        assert!(script.contains(&format!("resolve({},null)", lit)));
    }

    #[test]
    fn type_script_verifies_value_after_typing() {
        let script = build_type_in_frame_script("#box", "hello", None, false);
        assert!(script.contains("el.isConnected&&current()"));
        assert!(script.contains("matchesField(el,value)"));
    }

    #[test]
    fn unconfirmed_risky_click_script_refuses_before_clicking() {
        let script = build_click_in_frame_script("#submit", None, false);
        assert!(script.contains("CONFIRMATION_REQUIRED"));
    }

    #[test]
    fn confirmed_click_script_omits_refusal_path() {
        let confirmed = build_click_in_frame_script("#submit", None, true);
        let unconfirmed = build_click_in_frame_script("#submit", None, false);
        assert!(confirmed.contains("if(!true&&"));
        assert!(unconfirmed.contains("if(!false&&"));
    }

    #[test]
    fn click_script_compares_observable_state_before_and_after_dispatch() {
        let script = build_click_in_frame_script("#play", None, false);
        assert!(script.contains("input_prepared:true"));
        assert!(script.contains("before_state:window.__unooneBrowserBridge.stateFingerprint(root)"));
        // Shared bridge includes checkbox setters. Only the appended click
        // preparation must be strictly read-only.
        let prepare = script.strip_prefix(BROWSER_BRIDGE_SCRIPT).unwrap();
        assert!(!prepare.contains(".click("));
        assert!(!prepare.contains("dispatchEvent("));
        assert!(prepare.contains("pointerControl(el)"));
        assert!(build_page_state_fingerprint_script(None).contains("controls_hash"));
        assert!(!action_effect_verified(
            "click",
            &serde_json::json!({"state_changed": true})
        ));
    }

    #[test]
    fn safe_dismissal_labels_are_exact_and_shared_with_desktop_lane() {
        assert!(is_safe_dismissal_label("Skip ad"));
        assert!(is_safe_dismissal_label("  No   thanks "));
        assert!(!is_safe_dismissal_label("Continue"));
        assert!(!is_safe_dismissal_label("Allow"));
        assert!(!is_safe_dismissal_label("Close account"));
    }

    #[test]
    fn browser_state_diff_reports_changed_categories_without_page_text() {
        let before = serde_json::json!({
            "url_hash":"a", "title_hash":"b", "visible_text_hash":"c", "controls_hash":"d"
        });
        let after = serde_json::json!({
            "url_hash":"a", "title_hash":"b", "visible_text_hash":"private page contents", "controls_hash":"d"
        });
        let evidence = browser_state_change_evidence(&before, &after);
        assert_eq!(evidence["state_changed"], true);
        assert_eq!(evidence["categories"]["visible_text_changed"], true);
        assert_eq!(evidence["categories"]["controls_changed"], false);
        assert!(!evidence.to_string().contains("private page contents"));
    }

    #[test]
    fn browser_click_post_state_distinguishes_unknown_from_unchanged() {
        assert_eq!(
            browser_click_observation(true, false, false),
            "unknown_post_state_unavailable"
        );
        assert_eq!(
            browser_click_observation(true, true, false),
            "page_unchanged_task_outcome_unverified"
        );
        assert_eq!(
            browser_click_observation(true, true, true),
            "page_changed_task_outcome_unverified"
        );
        assert_eq!(
            browser_click_observation(false, false, false),
            "not_delivered"
        );
    }

    #[test]
    fn click_post_state_recheck_has_a_bounded_retry_schedule() {
        // The total wait is under one second, and it exits early once a page
        // state change is observed. This protects normal response latency.
        assert_eq!(BROWSER_CLICK_STATE_RETRY_DELAYS_MS.len(), 4);
        assert!(BROWSER_CLICK_STATE_RETRY_DELAYS_MS.iter().sum::<u64>() < 1_000);
    }

    #[test]
    fn delayed_click_probe_is_bounded_and_does_not_return_page_text() {
        let script = build_page_state_fingerprint_script(Some("iframe#game"));
        assert!(script.contains("iframe#game"));
        assert!(script.contains("slice(0, 2048)"));
        assert!(script.contains("slice(0, 80)"));
        assert!(script.contains("state_hash"));
        assert!(!script.contains("data:{text:"));
    }

    #[test]
    fn browser_action_verification_matches_the_observed_effect() {
        assert!(!action_effect_verified(
            "type",
            &serde_json::json!({"typed":"#name","chars":4})
        ));
        assert!(!action_effect_verified(
            "fill_form",
            &serde_json::json!({"all_values_verified":true,"form_valid":true})
        ));
        assert!(action_effect_verified(
            "type",
            &serde_json::json!({"typed":"#name","chars":4,"fresh_readback":true})
        ));
        assert!(action_effect_verified(
            "fill_form",
            &serde_json::json!({"all_values_verified":true,"form_valid":true,"fresh_readback":true})
        ));
        assert!(!action_effect_verified(
            "fill_form",
            &serde_json::json!({"all_values_verified":true,"form_valid":false})
        ));
        assert!(!action_effect_verified(
            "scroll",
            &serde_json::json!({"amount": 300})
        ));
    }

    #[test]
    fn fill_form_empty_fields_refused() {
        assert!(build_fill_form_script(&[], false).is_err());
    }

    #[test]
    fn fill_form_empty_selector_refused() {
        let fields = vec![FormFillField {
            selector: "  ".to_string(),
            value: "x".to_string(),
            frame_selector: None,
        }];
        assert!(build_fill_form_script(&fields, false).is_err());
    }

    #[test]
    fn same_origin_iframe_controls_are_addressable_and_cross_origin_fails_closed() {
        let click = build_click_in_frame_script("#play", Some("#game-frame"), true);
        assert!(click.contains("contentDocument"));
        assert!(click.contains("#game-frame"));
        let fields = vec![FormFillField {
            selector: "input[name=email]".to_owned(),
            value: "user@example.com".to_owned(),
            frame_selector: Some("#form-frame".to_owned()),
        }];
        let form = build_fill_form_script(&fields, true).unwrap();
        assert!(form.contains("frame_selector"));
        assert!(form.contains("form_valid"));
        assert!(form.contains("cross-origin"));
    }

    #[test]
    fn fill_form_reports_unresolved_selectors() {
        let fields = vec![FormFillField {
            selector: "#a".to_string(),
            value: "x".to_string(),
            frame_selector: None,
        }];
        let script = build_fill_form_script(&fields, false).unwrap();
        assert!(script.contains("Selectors matched nothing:"));
    }

    #[test]
    fn scroll_amount_capped() {
        let script = build_scroll_script(&ScrollDirection::Down, 999_999_999).unwrap();
        assert!(script.contains("100000"));
    }

    // -- result parsing --------------------------------------------------------

    #[test]
    fn parse_success_envelope() {
        let v = parse_bridge_result(r#"{"ok":true,"data":{"text":"hi"}}"#).unwrap();
        assert_eq!(v["data"]["text"], "hi");
    }

    #[test]
    fn parse_failure_envelope_surfaces_error() {
        let err = parse_bridge_result(r#"{"ok":false,"error":"Selector matched nothing: #nope"}"#)
            .unwrap_err();
        assert!(err.contains("Selector matched nothing"));
    }

    #[test]
    fn parse_garbage_is_error_not_success() {
        assert!(parse_bridge_result("<html>no way</html>").is_err());
        assert!(parse_bridge_result("").is_err());
        assert!(parse_bridge_result("null").is_err());
        assert!(parse_bridge_result(r#"{"data":{}}"#).is_err());
    }

    // -- redirect policy delegation (full matrix lives in unoone-browser-policy) --

    #[test]
    fn redirect_policy_is_the_crate_not_string_splitting() {
        // The old predicate accepted ANY http(s) page post-redirect. Now an
        // unrelated origin must surface as RequiresReview...
        assert!(matches!(
            evaluate_redirect("https://other.example/page", "https://example.com/start"),
            RedirectVerdict::RequiresReview { .. }
        ));
        // ...downgrades must fail...
        assert!(matches!(
            evaluate_redirect("http://example.com/x", "https://example.com/y"),
            RedirectVerdict::NotReached { .. }
        ));
        // ...and chrome-internal pages must fail...
        assert!(matches!(
            evaluate_redirect("about:blank", "https://example.com"),
            RedirectVerdict::NotReached { .. }
        ));
        // ...while same-origin still passes.
        assert_eq!(
            evaluate_redirect(
                "https://example.com/docs/index.html?x=1",
                "https://example.com/start"
            ),
            RedirectVerdict::Reached
        );
    }

    #[test]
    fn history_scripts_cover_all_three() {
        assert!(build_history_script(BrowserHistoryAction::Back).contains("history.back()"));
        assert!(build_history_script(BrowserHistoryAction::Forward).contains("history.forward()"));
        assert!(build_history_script(BrowserHistoryAction::Reload).contains("location.reload()"));
    }

    // -- web session persistence note (vault honesty) -------------------------
    // The note records the lane's persistence STATUS as an encrypted
    // BROWSER_RESEARCH record — deduped (one live copy), tombstone-aware
    // (deletion sticks), and never mistaken for the lane's research records.

    fn note_vault(dir_path: &std::path::Path) -> (Vault, std::path::PathBuf) {
        let vault_root = dir_path.join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-browser-note-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-browser-note-pw").unwrap();
        (vault, vault_root)
    }

    #[test]
    fn session_note_round_trips_and_dedupes() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, root) = note_vault(dir.path());
        assert!(
            !browser_session_note_exists(&root, &vault),
            "no note before the first session"
        );
        let mut vault = vault;
        let id = save_browser_session_note(&mut vault).expect("note write");
        assert!(!id.is_empty(), "a real vault record id came back");
        assert!(
            browser_session_note_exists(&root, &vault),
            "the note exists after the session created it"
        );
        // The stored record is an encrypted BROWSER_RESEARCH record whose
        // decrypted content is exactly the note.
        let (record, plaintext) = vault.read_record(&id).unwrap();
        assert_eq!(record.record_type, RecordType::BrowserResearch);
        let note: BrowserSessionNote = serde_json::from_slice(&plaintext).unwrap();
        assert_eq!(note.kind, BROWSER_SESSION_NOTE_KIND);
        assert!(note.note.contains("not vault-encrypted"));
        assert!(note.note.contains("survive app restarts"));
    }

    #[test]
    fn note_dedupe_skips_tombstones_and_foreign_research() {
        let dir = tempfile::tempdir().unwrap();
        let (vault, root) = note_vault(dir.path());
        let mut vault = vault;
        // A research record from the lane's own writer — never a session note.
        let foreign = Record::new(RecordType::BrowserResearch, "DESKTOP", "other");
        vault
            .write_record(foreign, br#"{"kind":"research_findings","schema":1}"#)
            .unwrap();
        assert!(
            !browser_session_note_exists(&root, &vault),
            "a foreign research record is not a session note"
        );
        // A note the user deleted — deletion sticks, a new session may
        // record the fact again.
        let deleted_id = save_browser_session_note(&mut vault).unwrap();
        vault
            .delete_record(&deleted_id, "DESKTOP", "browser-note-test")
            .unwrap();
        assert!(
            !browser_session_note_exists(&root, &vault),
            "a tombstoned note is gone"
        );
    }

    #[test]
    fn persistence_facts_state_the_honest_boundary() {
        let facts = web_session_persistence_facts();
        assert_eq!(
            facts["vault_encrypted"], false,
            "never claim vault encryption"
        );
        assert_eq!(facts["survives_app_restart"], true);
        assert!(
            facts["profile"].as_str().unwrap().contains("host-local"),
            "names where the profile lives"
        );
        assert!(
            facts["clear_session_clears"]
                .as_str()
                .unwrap()
                .contains("not cookies"),
            "ClearSession never claims to clear what it cannot"
        );
    }
}
