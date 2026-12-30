#![allow(dead_code)]
//! Experimental Windows dock. Keep the existing independently labelled WebviewWindow
//! and its dedicated agent session. Never create an app-origin iframe or put remote
//! content in the privileged main webview. Opt in from the main workspace for this dock only.
#[path = "download09.rs"]
mod download09;
#[path = "saved_sites.rs"]
mod saved_sites;
use crate::browser::{BrowserSession, BrowserStateHolder};
use std::sync::Arc;
use tauri::{Emitter, Manager};
pub const LABEL: &str = "browser-dock";
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DockRect {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}
impl DockRect {
    fn pixels(&self, scale: f64, width: u32, height: u32) -> Option<[i32; 4]> {
        if !scale.is_finite()
            || !(0.5..=6.).contains(&scale)
            || self.width < 180
            || self.height < 100
            || self.y < 24
        {
            return None;
        }
        let cv = |n: u32| (f64::from(n) * scale).round() as i32;
        let x = cv(self.x);
        let y = cv(self.y);
        // CSS viewport rounding can put the bottom/right edge one physical
        // pixel past the window. Clamp to the real window instead of rejecting
        // the whole placement and forcing a detached fallback.
        let r = cv(self.x.checked_add(self.width)?).min(width as i32);
        let b = cv(self.y.checked_add(self.height)?).min(height as i32);
        if r <= x || b <= y {
            return None;
        }
        Some([x, y, r - x, b - y])
    }
}
#[cfg(windows)]
fn place(
    main: &tauri::WebviewWindow,
    child: &tauri::WebviewWindow,
    rect: DockRect,
    ratio: f64,
    visibility: u64,
) -> bool {
    let Ok(size) = main.inner_size() else {
        return false;
    };
    let Some([x, y, w, h]) = rect.pixels(ratio, size.width, size.height) else {
        return false;
    };
    let (Ok(host), Ok(view)) = (main.hwnd(), child.hwnd()) else {
        return false;
    };
    let (host, view) = (host.0 as isize, view.0 as isize);
    if host == 0 || view == 0 || host == view {
        return false;
    }
    // On x64 LONG_PTR is pointer-sized. Restrict operations to the two app-owned HWNDs.
    #[link(name = "user32")]
    extern "system" {
        fn GetParent(hwnd: isize) -> isize;
        fn SetParent(hwnd: isize, parent: isize) -> isize;
        fn GetWindowLongPtrW(hwnd: isize, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: isize, index: i32, value: isize) -> isize;
        fn SetWindowPos(
            hwnd: isize,
            after: isize,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
    }
    // SAFETY: main-thread operation; handles come only from fixed app labels. No
    // handle from a website, IPC payload or desktop discovery is accepted.
    unsafe {
        let style = GetWindowLongPtrW(view, -16);
        if style == 0 {
            return false;
        }
        if GetParent(view) != host {
            if GetParent(view) != 0 {
                return false;
            }
            let child_style = (style & !(0x80cf0000_u32 as isize)) | 0x40000000;
            if SetWindowLongPtrW(view, -16, child_style) == 0 {
                return false;
            }
            SetParent(view, host);
            if GetParent(view) != host {
                SetWindowLongPtrW(view, -16, style);
                return false;
            }
        }
        // Check at SWP_SHOWWINDOW, not just before scheduling the UI callback.
        VISIBILITY.load(SeqCst) == visibility
            && SetWindowPos(view, 0, x, y, w, h, 0x0010 | 0x0020 | 0x0040) != 0
    }
}
#[cfg(not(windows))]
fn place(_: &tauri::WebviewWindow, _: &tauri::WebviewWindow, _: DockRect, _: f64, _: u64) -> bool {
    false
}
// Primary is the only input-capable agent session. Each other slot has a distinct
// WebView2 browsing context, NOT a separate profile or account. Never accept
// a label or HWND from IPC. A pin names a selection, not just a tab index.
const REFERENCE: &str = "browser-dock-reference";
use crate::browser::lifecycle::{destination, TAB_COUNT};
const LABELS: [&str; TAB_COUNT] = [LABEL, REFERENCE, "browser-dock-3", "browser-dock-4"];
#[derive(Default, Copy, Clone)]
pub(crate) struct Tabs {
    handles: [usize; TAB_COUNT],
    reads: [Option<Grant>; TAB_COUNT],
    active: usize,
}
#[derive(serde::Deserialize, serde::Serialize, Copy, Clone)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    generation: u64,
    tab: usize,
}

// Read pins are intentionally NOT selection pins. No input-capable API accepts
// them. A grant survives a foreground tab switch, not a navigation or a hide.
use crate::browser::{BrowserAction, BrowserActionResult};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
// Independent of selection: a hide must cancel shows, not invalidate the tab pin.
static VISIBILITY: AtomicU64 = AtomicU64::new(0);
pub(crate) fn visibility_epoch() -> u64 {
    VISIBILITY.load(SeqCst)
}
static PAGE: [AtomicU64; TAB_COUNT] = [const { AtomicU64::new(0) }; TAB_COUNT];
// Unguessable across app restarts, exactly representable in the JS adapter.
fn new_grant() -> u64 {
    1 + (uuid::Uuid::new_v4().as_u128() as u64 % ((1u64 << 53) - 1))
}
fn retire(tab: usize) {
    PAGE[tab].fetch_add(1, SeqCst);
}
#[derive(serde::Deserialize, serde::Serialize, Copy, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReadPin {
    pub tab: usize,
    pub grant: u64,
}
#[derive(Clone, Copy)]
struct Grant {
    pin: ReadPin,
    revision: u64,
    document: DocumentKey,
}
#[derive(Clone, Copy, PartialEq)]
struct DocumentKey {
    url_hash: [u8; 32],
    entry: [u8; 128],
    epoch: f64,
}
impl Grant {
    fn live(self) -> bool {
        PAGE[self.pin.tab].load(SeqCst) == self.revision
    }
}
const EXPIRED: &str = "Page access expired. Review the tab and grant read access again.";
// Do not install the input bridge or use a model-provided selector/script.
// One synchronous top-level observation; no field values or iframe traversal.
const READ_SCRIPT: &str = r#"(([kind,expectedUrl,expectedEntry,expectedEpoch])=>{
  if(window!==top || document.readyState!=='complete' || (kind==='grant' && document.visibilityState!=='visible')) return null;
  const entry=window.navigation?.currentEntry?.id, epoch=performance.timeOrigin, url=location.href;
  if(!entry || !(epoch>0) || url!==expectedUrl)return null;
  if(kind!=='grant' && (entry!==expectedEntry || epoch!==expectedEpoch)) return null;
  const title=document.title.slice(0,512);
  let data={url,title,readyState:document.readyState,timeOrigin:epoch};
  if(kind==='text') {
    // Do not expose draft editors or textarea defaults through body.innerText.
    // Refuse editable documents; skip form/editor subtrees without touching DOM.
    const body=document.body;
    if(!body || body.isContentEditable || document.designMode==='on')return null;
    let text='',truncated=false;
    if(!body.querySelector('textarea,select,[contenteditable],[role=textbox]')) {
      text=body.innerText||'';
    } else {
      const walker=document.createTreeWalker(body,NodeFilter.SHOW_TEXT);
      let seen=0;
      for(let n=walker.nextNode();n;n=walker.nextNode()){
        if(++seen>10000 || text.length>65536){truncated=true;break;}
        const p=n.parentElement;
        if(!p || p.isContentEditable || p.closest('textarea,select,script,style,noscript,template,[contenteditable],[role=textbox],[hidden],[aria-hidden=true]'))continue;
        if(!n.nodeValue.trim())continue;
        const range=document.createRange();range.selectNodeContents(n);
        if(!range.getClientRects().length || getComputedStyle(p).visibility!=='visible')continue;
        text+=(text?'\n':'')+n.nodeValue.slice(0,65537);
      }
    }
    let end=Math.min(text.length,65536);
    if(end && /[\uD800-\uDBFF]/.test(text[end-1]))end--;
    data={text:text.slice(0,end),truncated:truncated||text.length>end};
  } else if(kind==='controls') {
    const targets=[];
    for(const el of document.querySelectorAll('button,a[href],input,textarea,select,[role=button],[role=checkbox],[role=link]')) {
      if(targets.length===100)break;
      if(!el.checkVisibility({opacityProperty:true,visibilityProperty:true}) || el.matches('input[type=password],input[type=file]')) continue;
      // A control can itself be an editor or wrap a draft subtree.
      if(el.isContentEditable || el.closest?.('[contenteditable],[role=textbox]'))continue;
      const safeLabel=el.matches('button,a') && !el.querySelector('input,textarea,select,[contenteditable],[role=textbox]');
      const text=el.getAttribute('aria-label') || el.getAttribute('title') || (safeLabel ? el.innerText : '');
      targets.push({tag:el.tagName.toLowerCase(),text:(text||'').slice(0,160),disabled:el.matches(':disabled')});
    }
    data={targets,target_count:targets.length,truncated:targets.length===100};
  }
  return JSON.stringify({entry,epoch,url,title,data});
})(__ARGS__)"#;
fn read_window(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    active: Pin,
    tab: usize,
    grant: Option<ReadPin>,
) -> Result<String, String> {
    target(app, state, active)?;
    let label = *LABELS.get(tab).ok_or(EXPIRED)?;
    let view = app.get_webview_window(label).ok_or(EXPIRED)?;
    let tabs = snapshot(state)?;
    if identity(&view)? != tabs.handles[tab]
        || view.is_visible().ok() != Some(active.tab == tab)
        || !matches!(view.is_minimized(), Ok(false))
    {
        return Err(EXPIRED.into());
    }
    let url = view.url().map_err(|_| EXPIRED)?;
    if !crate::browser::web_location(&url) {
        return Err(EXPIRED.into());
    }
    if let Some(pin) = grant {
        if !tabs.reads[tab].is_some_and(|g| g.pin == pin && g.live()) {
            return Err(EXPIRED.into());
        }
    }
    state.lifecycle.check(active.generation)?;
    Ok(url.to_string())
}
fn sample_read(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    active: Pin,
    tab: usize,
    grant: Option<Grant>,
    kind: &str,
    expected: Option<&str>,
) -> Result<(DocumentKey, BrowserActionResult), String> {
    use sha2::{Digest, Sha256};
    let pin = grant.map(|g| g.pin);
    let url = read_window(app, state, active, tab, pin)?;
    if expected.is_some_and(|s| s != url) {
        return Err(EXPIRED.into());
    }
    let url_hash: [u8; 32] = Sha256::digest(url.as_bytes()).into();
    let args = if let Some(g) = grant {
        if g.document.url_hash != url_hash {
            return Err(EXPIRED.into());
        }
        let entry = std::str::from_utf8(&g.document.entry)
            .map_err(|_| EXPIRED)?
            .trim_end_matches('\0');
        serde_json::json!([kind, url, entry, g.document.epoch])
    } else {
        serde_json::json!([kind, url, null, null])
    };
    let script = READ_SCRIPT.replace("__ARGS__", &args.to_string());
    let raw = crate::browser::eval_bridge(app, LABELS[tab], &script).map_err(|_| EXPIRED)?;
    if raw.len() > 512 * 1024 {
        return Err(EXPIRED.into());
    }
    let mut v: serde_json::Value = serde_json::from_str(&raw).map_err(|_| EXPIRED)?;
    let valid_payload = match kind {
        "text" => {
            v["data"].as_object().is_some_and(|o| o.len() == 2)
                && v["data"]["text"]
                    .as_str()
                    .is_some_and(|t| t.encode_utf16().count() <= 65536)
                && v["data"]["truncated"].is_boolean()
        }
        "controls" => v["data"]["targets"].as_array().is_some_and(|items| {
            items.len() <= 100
                && v["data"]["target_count"].as_u64() == Some(items.len() as u64)
                && v["data"].as_object().is_some_and(|o| o.len() == 3)
                && v["data"]["truncated"].is_boolean()
                && items.iter().all(|item| {
                    item.as_object().is_some_and(|o| o.len() == 3)
                        && item["tag"].as_str().is_some_and(|t| t.len() <= 64)
                        && item["text"]
                            .as_str()
                            .is_some_and(|t| t.encode_utf16().count() <= 160)
                        && item["disabled"].is_boolean()
                })
        }),
        "grant" | "info" => {
            v["data"].as_object().is_some_and(|o| o.len() == 4)
                && v["data"]["url"].as_str() == Some(url.as_str())
                && v["data"]["readyState"] == "complete"
                && v["data"]["title"] == v["title"]
                && v["data"]["timeOrigin"] == v["epoch"]
        }
        _ => false,
    };
    if !valid_payload
        || !v["title"]
            .as_str()
            .is_some_and(|t| t.encode_utf16().count() <= 512)
        || v["url"].as_str() != Some(url.as_str())
        || !v["entry"]
            .as_str()
            .is_some_and(|s| !s.is_empty() && s.len() <= 128)
        || !v["epoch"].as_f64().is_some_and(|n| n > 0.)
        || !v["data"].is_object()
    {
        return Err(EXPIRED.into());
    }
    let entry = v["entry"].as_str().ok_or(EXPIRED)?.as_bytes();
    if entry.contains(&0) {
        return Err(EXPIRED.into());
    }
    let mut document = DocumentKey {
        url_hash,
        entry: [0; 128],
        epoch: v["epoch"].as_f64().ok_or(EXPIRED)?,
    };
    document.entry[..entry.len()].copy_from_slice(entry);
    if read_window(app, state, active, tab, pin)? != url {
        return Err(EXPIRED.into());
    }
    Ok((
        document,
        BrowserActionResult {
            success: true,
            verified: true,
            data: v["data"].take(),
            error: None,
            user_message: "Page observation only; no input sent.".into(),
            current_url: Some(url),
            current_title: v["title"].as_str().map(str::to_owned),
            screenshot_path: None,
            screenshot_sha256: None,
        },
    ))
}
fn grant_read(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pin: Pin,
    expected: &str,
) -> Result<ReadPin, String> {
    let _selection = state.selection.try_read().map_err(|_| "Browser busy")?;
    let _nav = state.navigation.try_lock().map_err(|_| "Browser busy")?;
    target(app, state, pin)?;
    let revision = PAGE[pin.tab].load(SeqCst);
    let (document, _) = sample_read(app, state, pin, pin.tab, None, "grant", Some(expected))?;
    let mut tabs = state.tabs.lock().map_err(|_| EXPIRED)?;
    state.lifecycle.check(pin.generation)?;
    let read = ReadPin {
        tab: pin.tab,
        grant: new_grant(),
    };
    let grant = Grant {
        pin: read,
        revision,
        document,
    };
    if !grant.live() {
        return Err(EXPIRED.into());
    }
    tabs.reads[pin.tab] = Some(grant);
    Ok(read)
}
pub(crate) fn observe(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pin: ReadPin,
    action: BrowserAction,
) -> Result<BrowserActionResult, String> {
    let kind = match action {
        BrowserAction::GetPageInfo => "info",
        BrowserAction::ExtractPageText => "text",
        BrowserAction::InspectInteractive => "controls",
        _ => return Err("This permission is read-only".into()),
    };
    let _selection = state.selection.try_read().map_err(|_| "Switching tabs")?;
    let _nav = state.navigation.try_lock().map_err(|_| "Browser busy")?;
    let generation = state.lifecycle.ticket()?;
    let tabs = snapshot(state)?;
    let grant = tabs
        .reads
        .get(pin.tab)
        .copied()
        .flatten()
        .filter(|g| g.pin == pin && g.live())
        .ok_or(EXPIRED)?;
    let active = Pin {
        generation,
        tab: tabs.active,
    };
    let (doc, result) = sample_read(app, state, active, pin.tab, Some(grant), kind, None)
        .inspect_err(|_| {
            retire(pin.tab);
        })?;
    if doc != grant.document || !grant.live() {
        retire(pin.tab);
        return Err(EXPIRED.into());
    }
    state.lifecycle.check(generation)?;
    Ok(result)
}
pub(crate) fn check_batch(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pins: &[ReadPin],
) -> Result<(), String> {
    let _lease = state.selection.try_read().map_err(|_| EXPIRED)?;
    let generation = state.lifecycle.ticket()?;
    let tabs = state.tabs.lock().map_err(|_| EXPIRED)?;
    if pins.is_empty()
        || pins.len() > 4
        || !app.state::<crate::DesktopVaultState>().is_unlocked_mirror()
        || !pins.iter().all(|p| {
            tabs.reads
                .get(p.tab)
                .copied()
                .flatten()
                .is_some_and(|g| g.pin == *p && g.live())
        })
    {
        return Err(EXPIRED.into());
    }
    state.lifecycle.check(generation)
}
pub(crate) fn check_read(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pin: ReadPin,
) -> Result<(), String> {
    observe(app, state, pin, BrowserAction::GetPageInfo).map(|_| ())
}

#[cfg(test)]
mod read_tests {
    use super::*;

    #[test]
    fn permission_and_selection_are_not_interchangeable() {
        let read = ReadPin {
            tab: 3,
            grant: new_grant(),
        };
        assert!((1..(1u64 << 53)).contains(&read.grant));
        let selected = Pin {
            tab: 3,
            generation: 2,
        };
        assert!(serde_json::from_value::<Pin>(serde_json::json!(read)).is_err());
        assert!(serde_json::from_value::<ReadPin>(serde_json::json!(selected)).is_err());
        let ambiguous = serde_json::json!({"tab":3,"generation":2,"grant":read.grant});
        assert!(serde_json::from_value::<Pin>(ambiguous.clone()).is_err());
        assert!(serde_json::from_value::<ReadPin>(ambiguous).is_err());
    }

    #[test]
    fn tab_invalidation_retires_a_grant_even_if_a_switch_copied_it() {
        let tab = 3;
        let grant = Grant {
            pin: ReadPin {
                tab,
                grant: new_grant(),
            },
            revision: PAGE[tab].load(SeqCst),
            document: DocumentKey {
                url_hash: [0; 32],
                entry: [0; 128],
                epoch: 1.0,
            },
        };
        assert!(grant.live());
        let snapshot = grant;
        retire(tab);
        assert!(!snapshot.live());
    }
}

fn identity(view: &tauri::WebviewWindow) -> Result<usize, String> {
    #[cfg(windows)]
    if let Ok(hwnd) = view.hwnd() {
        if hwnd.0 as usize != 0 {
            return Ok(hwnd.0 as usize);
        }
    }
    let _ = view;
    Err("Browser window identity unavailable".into())
}
fn snapshot(state: &BrowserStateHolder) -> Result<Tabs, String> {
    state
        .tabs
        .lock()
        .map(|s| *s)
        .map_err(|_| "Dock unavailable".into())
}
pub(crate) fn check_primary(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
) -> Result<(), String> {
    // A retained child is not permission to operate it while collapsed.
    // Check selection and visibility without discarding the retained page.
    target(
        app,
        state,
        Pin {
            tab: 0,
            generation: state.lifecycle.ticket()?,
        },
    )
    .map(|_| ())
}
pub(crate) fn primary_selected(state: &BrowserStateHolder) -> bool {
    snapshot(state).is_ok_and(|s| s.active == 0)
}
pub(crate) fn target(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pin: Pin,
) -> Result<&'static str, String> {
    state.lifecycle.check(pin.generation)?;
    let tabs = snapshot(state)?;
    if pin.tab != tabs.active || !app.state::<crate::DesktopVaultState>().is_unlocked_mirror() {
        return Err("Dock selection changed".into());
    }
    let main = app.get_webview_window("main").ok_or("Workspace closed")?;
    if !matches!(main.is_visible(), Ok(true)) || !matches!(main.is_minimized(), Ok(false)) {
        return Err("Restore the workspace before using the dock".into());
    }
    let label = LABELS[tabs.active];
    let view = app.get_webview_window(label).ok_or("Dock closed")?;
    if identity(&view)? != tabs.handles[tabs.active] || !matches!(view.is_visible(), Ok(true)) {
        return Err("Dock hidden or replaced".into());
    }
    state.lifecycle.check(pin.generation)?;
    Ok(label)
}
// The baseline eval may outlive a collapse. Recheck the view before dispatch
// and expire read access even for fragment/history moves without page loads.
pub(crate) fn begin_navigation(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pin: Option<Pin>,
    generation: u64,
) -> Result<(), String> {
    let pin = pin.unwrap_or(Pin { tab: 0, generation });
    target(app, state, pin)?;
    retire(pin.tab);
    Ok(())
}

// JS creates hidden about:blank placeholders. Tauri's on_download hook is
// builder-only: adopt neither a live page nor an unguarded controller. Build
// the actual child on a worker before its first placement (all dock labels).
fn guarded_child(
    app: &tauri::AppHandle,
    label: &'static str,
    generation: u64,
) -> Result<tauri::WebviewWindow, String> {
    let state = app.state::<Arc<BrowserStateHolder>>();
    state.lifecycle.check(generation)?;
    let blank = app.get_webview_window(label).ok_or("Dock unavailable")?;
    if !matches!(blank.is_visible(), Ok(false))
        || !blank.url().is_ok_and(|url| url.as_str() == "about:blank")
    {
        return Err("Expected a blank hidden dock".into());
    }
    drop(blank);
    crate::browser::close_window(app, label)?;
    state.lifecycle.check(generation)?;
    let url = tauri::WebviewUrl::External("about:blank".parse().map_err(|_| "Invalid blank page")?);
    let tab = LABELS
        .iter()
        .position(|s| *s == label)
        .ok_or("Unknown dock")?;
    retire(tab);
    let child = tauri::WebviewWindowBuilder::new(app, label, url)
        .title("UnoOne Browser")
        .visible(false)
        .focused(false)
        .decorations(false)
        .resizable(false)
        .skip_taskbar(true)
        .on_navigation(move |url| {
            retire(tab);
            url.as_str() == "about:blank" || crate::browser::web_location(url)
        })
        .on_page_load(move |_, _| retire(tab))
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .on_download(|_, _| false)
        .build()
        .map_err(|_| "Cannot install dock download guard")?;
    if state.lifecycle.check(generation).is_err()
        || !app.state::<crate::DesktopVaultState>().is_unlocked_mirror()
    {
        let _ = child.destroy();
        return Err("Dock interrupted".into());
    }
    Ok(child)
}
fn hide_all(app: &tauri::AppHandle) -> bool {
    let mut ok = true;
    for label in LABELS {
        if let Some(view) = app.get_webview_window(label) {
            ok &= view.hide().is_ok() && matches!(view.is_visible(), Ok(false));
        }
    }
    ok
}
pub(crate) fn close_all(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
) -> Result<bool, String> {
    download09::invalidate();
    hide_all(app);
    // Attempt every destruction even if one child fails. Forget all bindings.
    let mut closed = Ok(false);
    for label in LABELS.into_iter().rev() {
        let result = crate::browser::close_window(app, label);
        closed = closed.and_then(|any| result.map(|one| any || one));
    }
    *state.tabs.lock().map_err(|_| "Dock unavailable")? = Tabs::default();
    closed
}
pub(crate) fn on_lock(app: &tauri::AppHandle) {
    let state = app.state::<Arc<BrowserStateHolder>>();
    state.lifecycle.invalidate();
    download09::invalidate();
    let mut had_dock = false;
    if let Ok(mut slot) = state.session.lock() {
        *slot = None;
    }
    if let Ok(mut tabs) = state.tabs.lock() {
        had_dock = tabs.handles[0] != 0;
        *tabs = Tabs::default();
    }
    for label in LABELS {
        if let Some(view) = app.get_webview_window(label) {
            had_dock = true;
            let _ = view.hide();
            let _ = view.destroy();
        }
    }
    if had_dock {
        let _ = app.emit_to("main", "unoone:browser-dock-closed", ());
    }
}
fn select(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    pin: Pin,
    action: &str,
    destination_tab: Option<usize>,
) -> Result<Pin, String> {
    let _exclusive = state.selection.try_write().map_err(|_| "Browser is busy")?;
    let _idle = state.navigation.try_lock().map_err(|_| "Browser is busy")?;
    target(app, state, pin)?;
    let mut tabs = snapshot(state)?;
    let next = destination(&tabs.handles, tabs.active, action, destination_tab)?;
    let view = if action == "add" {
        guarded_child(app, LABELS[next], pin.generation)?
    } else {
        app.get_webview_window(LABELS[next]).ok_or("Missing tab")?
    };
    let id = identity(&view)?;
    if !matches!(view.is_visible(), Ok(false))
        || tabs
            .handles
            .iter()
            .enumerate()
            .any(|(i, h)| i != next && *h == id)
    {
        return Err("Tab is not independent".into());
    }
    if action == "add" {
        if !crate::browser::dock_ready(app, LABELS[next]) {
            return Err("Workspace tab unavailable".into());
        }
        tabs.handles[next] = id;
    } else if tabs.handles[next] != id {
        return Err("Tab replaced".into());
    }
    target(app, state, pin)?;
    download09::invalidate();
    if !hide_all(app) {
        return Err("Unable to hide tab".into());
    }
    if action == "remove" {
        crate::browser::close_window(app, LABELS[pin.tab])?;
        tabs.handles[pin.tab] = 0;
        tabs.reads[pin.tab] = None;
    }
    tabs.active = next;
    let mut slot = state.tabs.lock().map_err(|_| "Dock unavailable")?;
    let _changing = state.lifecycle.closing(pin.generation)?;
    *slot = tabs;
    Ok(Pin {
        generation: pin.generation + 2,
        tab: next,
    })
}
#[tauri::command]
pub async fn browser_dock(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    action: String,
    rect: Option<DockRect>,
    ratio: Option<f64>,
    pin: Option<Pin>,
    operation: Option<crate::browser::BrowserAction>,
    download: Option<download09::Request>,
    sites: Option<saved_sites::Request>,
    destination_tab: Option<usize>,
    expected_url: Option<String>,
    read_pin: Option<ReadPin>,
    visibility: Option<u64>,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Only the desktop workspace can arrange the browser".into());
    }
    // A deployment can still explicitly disable (0) or pre-enable (1) the
    // experiment. Otherwise only a foreground choice opts this instance in.
    if action == "restore_detached" {
        if !app.state::<crate::DesktopVaultState>().is_unlocked_mirror() {
            return Err("Unlock before restoring the browser".into());
        }
        let view = app
            .get_webview_window("browser-workspace")
            .ok_or("Browser unavailable")?;
        if view.is_minimized().map_err(|_| "Could not check browser")? {
            view.unminimize().map_err(|_| "Could not restore browser")?;
        }
        return Ok(serde_json::Value::Bool(
            view.is_visible().unwrap_or(false) && !view.is_minimized().unwrap_or(true),
        ));
    }
    let policy = std::env::var_os("UNOONE_BROWSER_DOCK");
    let enabled = cfg!(all(windows, target_pointer_width = "64"))
        && policy
            .as_deref()
            .map_or(true, |v| v == std::ffi::OsStr::new("1"));
    let state = app.state::<Arc<BrowserStateHolder>>().inner().clone();
    if action == "revoke_read" {
        let read = read_pin.ok_or(EXPIRED)?;
        let mut tabs = state.tabs.lock().map_err(|_| EXPIRED)?;
        if let Some(slot) = tabs.reads.get_mut(read.tab) {
            if slot.is_some_and(|g| g.pin == read) {
                retire(read.tab);
                *slot = None;
            }
        }
        return Ok(serde_json::Value::Bool(true));
    }
    if matches!(action.as_str(), "grant_read" | "reads") {
        if !enabled {
            return Err("Dock disabled".into());
        }
        let pin = pin.ok_or("Missing tab pin")?;
        if action == "reads" {
            target(&app, &state, pin)?;
            // A same-document route can change without a page-load event.
            // Retire only the exact grant sampled, not a subsequent regrant.
            use sha2::{Digest, Sha256};
            let _selection = state.selection.try_read().map_err(|_| EXPIRED)?;
            let pins: Vec<_> = snapshot(&state)?
                .reads
                .into_iter()
                .flatten()
                .filter(|g| g.live())
                .filter(|g| {
                    let tab = g.pin.tab;
                    let matches = app
                        .get_webview_window(LABELS[tab])
                        .and_then(|w| w.url().ok())
                        .filter(crate::browser::web_location)
                        .is_some_and(|u| {
                            let hash: [u8; 32] = Sha256::digest(u.as_str().as_bytes()).into();
                            hash == g.document.url_hash
                        });
                    if !matches {
                        if let Ok(mut tabs) = state.tabs.lock() {
                            if tabs.reads[tab].is_some_and(|saved| saved.pin == g.pin) {
                                retire(tab);
                                tabs.reads[tab] = None;
                            }
                        }
                    }
                    matches && g.live()
                })
                .map(|g| g.pin)
                .collect();
            target(&app, &state, pin)?;
            return Ok(serde_json::json!(pins));
        }
        let url = expected_url.ok_or(EXPIRED)?;
        return tauri::async_runtime::spawn_blocking(move || {
            grant_read(&app, &state, pin, &url).map(|read| serde_json::json!(read))
        })
        .await
        .map_err(|_| EXPIRED)?;
    }
    if action == "sites" {
        if !enabled {
            return Err("Dock disabled".into());
        }
        let pin = pin.ok_or("Missing tab pin")?;
        let r = sites.ok_or("Missing site request")?;
        return tauri::async_runtime::spawn_blocking(
            move || -> Result<serde_json::Value, String> {
                let _selection = state
                    .selection
                    .try_read()
                    .map_err(|_| "Switch in progress")?;
                let host = app.state::<crate::DesktopVaultState>();
                let epoch = host.lock_epoch.load(std::sync::atomic::Ordering::SeqCst);
                let label = target(&app, &state, pin)?;
                let origin = app
                    .get_webview_window(label)
                    .and_then(|w| w.url().ok())
                    .filter(|u| u.username().is_empty() && u.password().is_none())
                    .map(|u| u.origin().ascii_serialization());
                target(&app, &state, pin)?;
                let mut guard = host.vault.try_lock().map_err(|_| "Vault busy")?;
                if epoch != host.lock_epoch.load(std::sync::atomic::Ordering::SeqCst)
                    || !host.is_unlocked_mirror()
                {
                    return Err("Vault changed".into());
                }
                state.lifecycle.check(pin.generation)?;
                saved_sites::apply(
                    guard.as_mut().ok_or("Vault unavailable")?,
                    r,
                    epoch as u64,
                    origin.as_deref(),
                )
                .map_err(String::from)
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    if action == "download" {
        if !enabled {
            return Err("Dock disabled".into());
        }
        return download09::handle(
            &app,
            &state,
            pin.ok_or("Missing tab pin")?,
            download.ok_or("Missing request")?,
        )
        .await
        .map_err(String::from);
    }
    if matches!(
        action.as_str(),
        "add" | "remove" | "switch" | "operate" | "url" | "stop"
    ) {
        if !enabled {
            return Err("Dock disabled".into());
        }
        let pin = pin.ok_or("Missing tab pin")?;
        if action == "stop" {
            #[cfg(not(windows))]
            return Err("Native navigation stop requires Windows".into());
            #[cfg(windows)]
            {
                let label = target(&app, &state, pin)?;
                let web = app.get_webview_window(label).ok_or("Tab unavailable")?;
                let (tx, rx) = tokio::sync::oneshot::channel();
                web.with_webview(move |native| {
                    // This callback owns the exact selected WebView2 controller,
                    // not a URL lookup. Never transfer a stop across a switch.
                    let Ok(_guard) = state.selection.try_read() else {
                        return;
                    };
                    if tx.is_closed() || target(&app, &state, pin).is_err() {
                        return;
                    }
                    // SAFETY: Tauri dispatches on the controller UI thread. No
                    // COM handle or window pointer crosses the callback.
                    let ok = unsafe {
                        native
                            .controller()
                            .CoreWebView2()
                            .and_then(|w| w.Stop())
                            .is_ok()
                    };
                    let _ = tx.send(ok);
                })
                .map_err(|_| "Native stop unavailable")?;
                return Ok(serde_json::Value::Bool(matches!(
                    tokio::time::timeout(std::time::Duration::from_secs(2), rx).await,
                    Ok(Ok(true))
                )));
            }
        }
        if action == "url" {
            let label = target(&app, &state, pin)?;
            let url = app
                .get_webview_window(label)
                .and_then(|view| view.url().ok())
                .filter(crate::browser::web_location);
            target(&app, &state, pin)?;
            return Ok(url.map_or(serde_json::Value::Null, |u| {
                serde_json::Value::String(u.to_string())
            }));
        }
        return tauri::async_runtime::spawn_blocking(move || {
            if action == "operate" {
                let result = crate::browser::dock_execute(
                    operation.ok_or("Missing operation")?,
                    app,
                    state,
                    pin,
                )?;
                Ok(serde_json::json!(result))
            } else {
                Ok(serde_json::json!(select(
                    &app,
                    &state,
                    pin,
                    &action,
                    destination_tab
                )?))
            }
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    if action == "hide" {
        // Never wait for a selection transition (even an odd lifecycle ticket).
        VISIBILITY.fetch_add(1, SeqCst);
        for tab in 0..TAB_COUNT {
            retire(tab);
        }
        let hidden = hide_all(&app);
        download09::invalidate();
        return Ok(serde_json::Value::Bool(hidden));
    }
    let preparing = action == "prepare";
    let epoch = VISIBILITY.load(SeqCst);
    let generation = if preparing && pin.is_none() {
        let target = state.lifecycle.next_open();
        let pending = state.clone();
        let opened = tauri::async_runtime::spawn_blocking(move ||
            pending.lifecycle.wait_open(target, || std::thread::sleep(std::time::Duration::from_millis(20)))
        ).await.map_err(|e| e.to_string())??;
        if epoch != VISIBILITY.load(SeqCst) || !app.state::<crate::DesktopVaultState>().is_unlocked_mirror() {
            return Err("Browser visibility changed".into());
        }
        state.lifecycle.check(opened)?;
        opened
    } else {
        state.lifecycle.ticket()?
    };
    let ok = arrange(
        window, app, action, rect, ratio, enabled, pin, generation, visibility,
    )
    .await?;
    if ok && preparing {
        let tab = snapshot(&state)?.active;
        state.lifecycle.check(generation)?;
        return Ok(serde_json::json!({"pin": Pin { generation, tab }, "visibility": epoch}));
    }
    Ok(serde_json::Value::Bool(ok))
}
async fn arrange(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    action: String,
    rect: Option<DockRect>,
    ratio: Option<f64>,
    enabled: bool,
    pin: Option<Pin>,
    ticket: u64,
    visibility: Option<u64>,
) -> Result<bool, String> {
    if action == "enabled" {
        return Ok(enabled
            && app.get_webview_window("browser-workspace").is_none()
            && app.state::<crate::DesktopVaultState>().is_unlocked_mirror());
    }
    let state = app.state::<Arc<BrowserStateHolder>>().inner().clone();

    if action == "close" {
        return tauri::async_runtime::spawn_blocking(move || {
            // A detached fallback also issues this cleanup when no dock exists.
            // Do not invalidate an in-flight standalone open in that case.
            if LABELS
                .iter()
                .all(|label| app.get_webview_window(label).is_none())
                && !state
                    .session
                    .lock()
                    .map_err(|_| "Browser state unavailable")?
                    .as_ref()
                    .is_some_and(|s| s.window_label == LABEL)
            {
                return Ok(true);
            }
            let _closing = state.lifecycle.closing(ticket)?;
            close_all(&app, &state)?;
            let mut slot = state
                .session
                .lock()
                .map_err(|_| "Browser state unavailable")?;
            if slot.as_ref().is_some_and(|s| s.window_label == LABEL) {
                *slot = None;
            }
            Ok::<bool, String>(true)
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    if !enabled
        || !matches!(action.as_str(), "prepare" | "place")
        || app.get_webview_window("browser-workspace").is_some()
    {
        return Ok(false);
    }
    let tabs = snapshot(&state)?;
    if pin.map_or(tabs.handles[0] != 0, |p| {
        p.tab != tabs.active || p.generation != ticket
    }) {
        return Err("Stale dock placement".into());
    }
    let label = LABELS[tabs.active];
    let view = if tabs.handles[tabs.active] == 0 {
        if action != "prepare" || tabs.active != 0 {
            return Ok(false);
        }
        let handle = app.clone();
        tauri::async_runtime::spawn_blocking(move || guarded_child(&handle, LABEL, ticket))
            .await
            .map_err(|_| "Dock creation failed")??
    } else {
        app.get_webview_window(label).ok_or("Dock closed")?
    };
    let hwnd = identity(&view)?;
    if tabs.handles[tabs.active] != 0 && tabs.handles[tabs.active] != hwnd {
        return Err("Dock replaced".into());
    }
    if action == "place" {
        let visibility = visibility.ok_or("Missing visibility token")?;
        if pin.is_none() || VISIBILITY.load(SeqCst) != visibility {
            return Ok(false);
        }
        let Some(rect) = rect else { return Ok(false) };
        let Some(scale) = ratio else { return Ok(false) };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = app.clone();
        app.run_on_main_thread(move || {
            let open = handle
                .state::<crate::DesktopVaultState>()
                .is_unlocked_mirror();
            // A switch hides all views before committing the new ticket. Never
            // let a queued placement re-show the previous tab in that interval.
            let browser = handle.state::<Arc<BrowserStateHolder>>();
            let selection = browser.selection.try_read();
            let ok = !tx.is_closed()
                && open
                && selection.is_ok()
                && browser.lifecycle.check(ticket).is_ok()
                && handle.get_webview_window("browser-workspace").is_none()
                && place(&window, &view, rect, scale, visibility);
            if ok && VISIBILITY.load(SeqCst) != visibility {
                let _ = view.hide();
            }
            let _ = tx.send(ok);
        })
        .map_err(|_| "Window placement unavailable")?;
        if !matches!(
            tokio::time::timeout(std::time::Duration::from_secs(3), rx).await,
            Ok(Ok(true))
        ) {
            return Ok(false);
        }
        return Ok(VISIBILITY.load(SeqCst) == visibility && state.lifecycle.check(ticket).is_ok());
    }
    // Prepare and bind while hidden. Return the selection even when interrupted;
    // only a separate, still-current placement request may show this child.
    let already = state
        .session
        .lock()
        .map_err(|_| "Browser state unavailable")?
        .as_ref()
        .is_some_and(|s| s.window_label == LABEL);
    if !already {
        if tabs.active != 0 {
            return Ok(false);
        }
        let probe = app.clone();
        if !tauri::async_runtime::spawn_blocking(move || crate::browser::dock_ready(&probe, LABEL))
            .await
            .unwrap_or(false)
        {
            return Ok(false);
        }
        if !app.state::<crate::DesktopVaultState>().is_unlocked_mirror()
            || app
                .get_webview_window(LABEL)
                .as_ref()
                .and_then(|v| identity(v).ok())
                != Some(hwnd)
        {
            return Ok(false);
        }
        let mut slot = state.session.lock().map_err(|_| "Browser unavailable")?;
        state.lifecycle.check(ticket)?;
        if slot.as_ref().is_some_and(|s| s.window_label != LABEL) {
            return Ok(false);
        }
        let mut registered = state.tabs.lock().map_err(|_| "Dock unavailable")?;
        state.lifecycle.check(ticket)?;
        registered.handles[0] = hwnd;
        drop(registered);
        if slot.is_none() {
            *slot = Some(BrowserSession {
                window_label: LABEL.into(),
                current_url: None,
                title: None,
            })
        }
        drop(slot);
        crate::browser::dock_bound(&app, &state);
    }
    state.lifecycle.check(ticket)?;
    Ok(app
        .get_webview_window(label)
        .as_ref()
        .and_then(|v| identity(v).ok())
        == Some(hwnd))
}
