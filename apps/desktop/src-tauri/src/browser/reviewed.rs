//! Manual, one-hop progression. Never exposed as an agent action. A pending
//! review stores no URLs, result text or field values, only a one-use binding.
use super::{eval_bridge, with_session, BrowserStateHolder};
use crate::browser_dock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, Url};

const JS: &str = include_str!("reviewed.js");
const HOLD:&str="Review unavailable or changed. Check the visible primary page, control and result details. Only plain static HTTPS pages are supported.";
const UNCERTAIN:&str="Outcome unknown. The action may have taken effect. Check the site manually before doing anything else. No retry was sent.";
const TTL: Duration = Duration::from_secs(60);
type Check<T> = Result<T, String>;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Review {
        goal: Goal,
    },
    Cancel {
        nonce: String,
    },
    Approve {
        goal: Goal,
        nonce: String,
        digest: String,
    },
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Goal {
    kind: String,
    target: String,
    result_url: String,
    result_id: String,
    result_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    file: Option<TextSelection>,
}
// Main WebView picker snapshot only. Never open a path or read page-selected data.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TextSelection {
    selection: String,
    name: String,
    text: String,
}
impl TextSelection {
    fn valid(&self) -> bool {
        self.selection.len() == 36
            && self
                .selection
                .bytes()
                .all(|c| c.is_ascii_hexdigit() || c == b'-')
            && self.name.strip_suffix(".txt").is_some_and(id)
            && (1..=4096).contains(&self.text.len())
            && !self.text.trim().is_empty()
            && self
                .text
                .bytes()
                .all(|c| matches!(c, 32..=126 | b'\n' | b'\r' | b'\t'))
    }
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    value: String,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Doc {
    url: String,
    entry: String,
    epoch: f64,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    doc: Doc,
    label: String,
    destination: String,
    fields: Vec<Field>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Readback {
    doc: Doc,
    text: String,
}
#[derive(Serialize, PartialEq)]
struct Pin {
    ticket: u64,
    label: String,
    hwnd: u64,
}

pub(super) struct Pending {
    nonce: String,
    digest: String,
    opened: Instant,
}
impl Pending {
    fn accepts(&self, nonce: &str, digest: &str) -> bool {
        self.opened.elapsed() < TTL && self.nonce == nonce && self.digest == digest
    }
}
fn id(s: &str) -> bool {
    s.len() <= 64
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
// Keep review unambiguous (no controls, bidi overrides or invisible separators).
fn plain(s: &str, n: usize) -> bool {
    s.len() <= n && s.bytes().all(|b| matches!(b, 32..=126))
}
fn address(s: &str) -> Check<Url> {
    let u = Url::parse(s).map_err(|_| HOLD)?;
    if !plain(s, 2048)
        || u.as_str() != s
        || u.scheme() != "https"
        || u.host_str().is_none()
        || u.fragment().is_some()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return Err(HOLD.into());
    }
    Ok(u)
}
impl Goal {
    fn validate(&self, source: &Url) -> Check<()> {
        let result = address(&self.result_url)?;
        if self.kind == "upload" {
            // Only an audited static page AND endpoint, never a whole origin.
            if option_env!("UNOONE_REVIEWED_TXT_SOURCE") != Some(source.as_str()) {
                return Err("Text uploads are disabled on this page. An audited static source and exact destination must be configured at build time.".into());
            }
            if option_env!("UNOONE_REVIEWED_TXT_DESTINATION") != Some(result.as_str())
                || result.origin() != source.origin()
                || result == *source
                || result.query().is_some()
                || source.query().is_some()
                || !id(&self.target)
                || !self.result_id.is_empty()
                || !self.result_text.is_empty()
                || !self.file.as_ref().is_some_and(TextSelection::valid)
            {
                return Err(HOLD.into());
            }
            return Ok(());
        }
        if self.file.is_some()
            || result.origin() != source.origin()
            || result == *source
            || !matches!(self.kind.as_str(), "next" | "submit")
            || !id(&self.target)
            || !id(&self.result_id)
            || !plain(&self.result_text, 160)
            || self.result_text.trim().is_empty()
        {
            return Err(HOLD.into());
        }
        Ok(())
    }
    fn check(&self, source: &Url, s: &Snapshot) -> Check<()> {
        let dest = address(&s.destination)?;
        if !s.doc.valid(source.as_str())
            || dest.origin() != source.origin()
            || !plain(&s.label, 96)
            || s.label.trim().is_empty()
            || (self.kind == "next" && (s.destination != self.result_url || !s.fields.is_empty()))
            || (self.kind == "submit" && !(1..=12).contains(&s.fields.len()))
        {
            return Err(HOLD.into());
        }
        if self.kind == "upload" {
            return match s.fields.as_slice() {
                [f] if s.destination == self.result_url
                    && id(&f.name)
                    && f.name.len() <= 48
                    && f.kind == "file"
                    && f.value.is_empty() =>
                {
                    Ok(())
                }
                _ => Err(HOLD.into()),
            };
        }
        for (i, f) in s.fields.iter().enumerate() {
            if !id(&f.name)
                || f.name.len() > 48
                || !plain(&f.value, 240)
                || !matches!(
                    f.kind.as_str(),
                    "text" | "email" | "tel" | "number" | "date"
                )
                || s.fields[..i].iter().any(|p| p.name == f.name)
            {
                return Err(HOLD.into());
            }
        }
        Ok(())
    }
    fn observed(&self, before: &Doc, after: &Readback) -> bool {
        after.doc.valid(&self.result_url)
            && after.text == self.result_text
            && before.entry != after.doc.entry
            && before.epoch != after.doc.epoch
    }
}
impl Doc {
    fn valid(&self, url: &str) -> bool {
        self.url == url && self.epoch > 0.0 && !self.entry.is_empty() && plain(&self.entry, 128)
    }
}
fn pin(app: &AppHandle, state: &BrowserStateHolder) -> Check<(Pin, Url)> {
    let ticket = state.lifecycle.ticket()?;
    if !app.state::<crate::DesktopVaultState>().is_unlocked_mirror()
        || !browser_dock::primary_selected(state)
    {
        return Err(HOLD.into());
    }
    let label =
        with_session(state, |slot| slot.as_ref().map(|s| s.window_label.clone()))?.ok_or(HOLD)?;
    match label.as_str() {
        browser_dock::LABEL => browser_dock::check_primary(app, state)?,
        // Only the guarded primary has native unreviewed downloads denied.
        _ => return Err(HOLD.into()),
    }
    let view = app.get_webview_window(&label).ok_or(HOLD)?;
    if !matches!(view.is_visible(), Ok(true)) || !matches!(view.is_minimized(), Ok(false)) {
        return Err(HOLD.into());
    }
    #[cfg(windows)]
    let hwnd = view.hwnd().map_err(|_| HOLD)?.0 as usize as u64;
    #[cfg(not(windows))]
    let hwnd = 0;
    if hwnd == 0 {
        return Err("Native window binding requires Windows".into());
    }
    let url = address(view.url().map_err(|_| HOLD)?.as_str())?;
    state.lifecycle.check(ticket)?;
    Ok((
        Pin {
            ticket,
            label,
            hwnd,
        },
        url,
    ))
}
fn eval(app: &AppHandle, p: &Pin, data: Value) -> Check<String> {
    let raw = eval_bridge(app, &p.label, &format!("{JS}({data})")).map_err(|_| HOLD)?;
    if raw.len() > 16384 {
        return Err(HOLD.into());
    }
    Ok(raw)
}
fn read_result(
    app: &AppHandle,
    state: &BrowserStateHolder,
    p: &Pin,
    g: &Goal,
    before: &Doc,
) -> Check<Readback> {
    // Only wait for navigation; never repeat the effect. Require a new ready
    // document AND an exact visible receipt, not a dispatch or URL change.
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        let (live, url) = pin(app, state)?;
        if live != *p {
            return Err(HOLD.into());
        }
        if url.as_str() == g.result_url {
            let raw = eval(app, p, json!({"mode":"read","id":g.result_id}))?;
            if raw != "null" {
                let receipt: Readback = serde_json::from_str(&raw).map_err(|_| HOLD)?;
                if g.observed(before, &receipt) && pin(app, state)? == (live, url) {
                    return Ok(receipt);
                }
                return Err(HOLD.into());
            }
        } else if url.as_str() != before.url {
            return Err(HOLD.into());
        }
        std::thread::sleep(Duration::from_millis(125));
    }
    Err(HOLD.into())
}
fn cache(state: &BrowserStateHolder, p: &Pin, url: Option<String>) -> Check<()> {
    with_session(state, |slot| {
        state.lifecycle.check(p.ticket)?;
        let session = slot
            .as_mut()
            .filter(|s| s.window_label == p.label)
            .ok_or(HOLD)?;
        session.current_url = url;
        session.title = None;
        Ok::<(), String>(())
    })?
}
fn run(app: &AppHandle, state: &BrowserStateHolder, request: Request) -> Check<Value> {
    // Serialize with all ordinary browser actions and dock transitions. Take
    // approval BEFORE re-probing; errors, cancellation and drift burn the token.
    let (goal, approval) = {
        let mut slot = state.review.lock().map_err(|_| HOLD)?;
        match request {
            Request::Cancel { nonce } => {
                if slot.as_ref().is_some_and(|p| p.nonce == nonce) {
                    slot.take();
                }
                return Ok(json!({"cancelled":true}));
            }
            Request::Review { goal } => {
                slot.take();
                (goal, None)
            }
            Request::Approve {
                goal,
                nonce,
                digest,
            } => {
                let grant = slot.take().ok_or(HOLD)?;
                if !grant.accepts(&nonce, &digest) {
                    return Err(HOLD.into());
                }
                (goal, Some(grant))
            }
        }
    };
    let _selection = state.selection.try_write().map_err(|_| "Browser busy")?;
    let _navigation = state.navigation.try_lock().map_err(|_| "Browser busy")?;
    let bound = pin(app, state)?;
    let (p, url) = (&bound.0, &bound.1);
    goal.validate(url)?;
    let raw = eval(
        app,
        p,
        json!({"mode":"preview","kind":goal.kind,"id":goal.target}),
    )?;
    let snapshot: Snapshot = serde_json::from_str(&raw).map_err(|_| HOLD)?;
    goal.check(url, &snapshot)?;
    if pin(app, state)? != bound {
        return Err(HOLD.into());
    }
    let nonce = approval
        .as_ref()
        .map(|a| a.nonce.clone())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let digest = crate::plan_approval::plan_digest(
        &json!(["manual-browser-v1", nonce, p, goal, raw]).to_string(),
    );
    let sha = goal
        .file
        .as_ref()
        .map(|f| crate::plan_approval::plan_digest(&f.text));
    let Some(grant) = approval else {
        *state.review.lock().map_err(|_| HOLD)? = Some(Pending {
            nonce: nonce.clone(),
            digest: digest.clone(),
            opened: Instant::now(),
        });
        return Ok(
            json!({"nonce":nonce,"digest":digest,"source":snapshot.doc.url,"label":snapshot.label,"destination":snapshot.destination,"fields":snapshot.fields,"goal":goal,"sha":sha}),
        );
    };
    if !grant.accepts(&nonce, &digest) || pin(app, state)? != bound {
        return Err(HOLD.into());
    }
    // Bound a queued renderer call as well as the worker admission. A late
    // callback timeout is still uncertain; never send a second request.
    let remaining = TTL.checked_sub(grant.opened.elapsed()).ok_or(HOLD)?;
    let deadline = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| HOLD)?
        .as_millis() as u64
        + remaining.as_millis().min(2500) as u64;
    if let (Some(file), Some(hash)) = (&goal.file, &sha) {
        // No navigation; do not replay on timeout. Only expose frozen bytes to
        // the trusted renderer at apply, never to a preview or receipt probe.
        let job = uuid::Uuid::new_v4().to_string();
        state.lifecycle.check(p.ticket)?;
        let sent = eval(
            app,
            p,
            json!({"mode":"apply","kind":"upload","id":goal.target,"expected":raw,"deadline":deadline,"source":url.as_str(),"endpoint":goal.result_url,"job":job,"name":file.name,"text":file.text}),
        );
        if sent.as_deref() != Ok("dispatched") {
            return Err(UNCERTAIN.into());
        }
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            if pin(app, state).map_err(|_| UNCERTAIN)? != bound {
                break;
            }
            let result = eval(
                app,
                p,
                json!({"mode":"receipt","kind":"upload","id":goal.target,"expected":raw,"job":job}),
            )
            .map_err(|_| UNCERTAIN)?;
            if result == *hash && pin(app, state).map_err(|_| UNCERTAIN)? == bound {
                return Ok(json!({"observed":true,"url":goal.result_url,"element":"","text":hash}));
            }
            if result != "pending" {
                break;
            }
            std::thread::sleep(Duration::from_millis(125));
        }
        return Err(UNCERTAIN.into());
    }
    // An uncertain dispatch must not leave the old page cached as current.
    cache(state, p, None)?;
    state.lifecycle.check(p.ticket)?;
    let sent = eval(
        app,
        p,
        json!({"mode":"apply","id":goal.target,"kind":goal.kind,"expected":raw,"deadline":deadline}),
    );
    if sent.as_deref() != Ok("dispatched") {
        return Err(UNCERTAIN.into());
    }
    let observed = read_result(app, state, p, &goal, &snapshot.doc).map_err(|_| UNCERTAIN)?;
    cache(state, p, Some(observed.doc.url.clone())).map_err(|_| UNCERTAIN)?;
    Ok(
        json!({"observed":true,"url":observed.doc.url,"element":goal.result_id,"text":observed.text}),
    )
}
#[tauri::command]
pub(crate) async fn browser_review_step(
    window: tauri::WebviewWindow,
    app: AppHandle,
    state: tauri::State<'_, Arc<BrowserStateHolder>>,
    request: Request,
) -> Check<Value> {
    crate::require_main(&window)?;
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || run(&app, &state, request))
        .await
        .map_err(|_| UNCERTAIN.to_owned())?
}

#[cfg(test)]
mod tests {
    use super::*;
    fn goal() -> Goal {
        Goal {
            kind: "submit".into(),
            target: "save".into(),
            result_id: "receipt".into(),
            result_url: "https://test.invalid/done".into(),
            result_text: "Saved".into(),
            file: None,
        }
    }
    #[test]
    fn receipt_is_exact_and_needs_fresh_navigation() {
        let g = goal();
        let before = Doc {
            url: "https://test.invalid/form".into(),
            entry: "a".into(),
            epoch: 1.,
        };
        let mut after = Readback {
            doc: Doc {
                url: g.result_url.clone(),
                entry: "b".into(),
                epoch: 2.,
            },
            text: "Saved".into(),
        };
        assert!(g.observed(&before, &after));
        after.text = "Not Saved".into();
        assert!(!g.observed(&before, &after));
        after.text = "Saved".into();
        after.doc.epoch = 1.;
        assert!(!g.observed(&before, &after));
        after.doc.epoch = 2.;
        after.doc.entry = "a".into();
        assert!(!g.observed(&before, &after));
        after.doc.entry = "b".into();
        after.doc.url.push_str("?other");
        assert!(!g.observed(&before, &after));
    }
    #[test]
    fn refuse_cross_origin_downgrade_and_selector_syntax() {
        let source = address("https://test.invalid/form").unwrap();
        assert!(goal().validate(&source).is_ok());
        for bad in [
            "https://other.invalid/done",
            "http://test.invalid/done",
            "https://user@test.invalid/done",
            "https://test.invalid/form",
            "https://test.invalid/done#ok",
            "https://test.invalid:8443/done",
        ] {
            let mut g = goal();
            g.result_url = bad.into();
            assert!(g.validate(&source).is_err());
        }
        for target in ["#x", "x,t", "", "a b", "x\u{202e}"] {
            let mut g = goal();
            g.target = target.into();
            assert!(g.validate(&source).is_err());
        }
        let mut g = goal();
        g.kind = "upload".into();
        assert!(g.validate(&source).is_err());
    }
    #[test]
    fn scoped_expiring_decision_only() {
        let mut grant = Pending {
            nonce: "one".into(),
            digest: "plan".into(),
            opened: Instant::now(),
        };
        assert!(grant.accepts("one", "plan"));
        assert!(!grant.accepts("two", "plan"));
        assert!(!grant.accepts("one", "other"));
        grant.opened -= TTL;
        assert!(!grant.accepts("one", "plan"));
        assert!(
            serde_json::from_str::<Request>(r#"{"operation":"approve","confirmed":true}"#).is_err()
        );
    }
}
