//! One opt-in browser.act observation, not an input permit. Never create, bind,
//! focus or navigate a window here. Keep native identity and URL out of transcripts.
use inbharat_harness_core::{runtime::SurfaceContract, ToolArguments, ToolOutput, Value};
use std::collections::BTreeMap;

pub(crate) const STOP: &str = "Checkbox unverified. Use ‘inspect browser checkbox #id checked’ or ‘inspect browser checkbox #id unchecked’ with Full Access on a visible managed page. No input sent.";

#[derive(Debug, PartialEq)]
pub(crate) struct Goal {
    id: String,
    checked: bool,
}

// Reserve the command family, including malformed and mixed-action tails. Never
// parse history, a rider, a model proposal, a label or an inferred continuation.
pub(crate) fn parse(message: &str) -> Result<Option<Goal>, &'static str> {
    let mut words = message.split_whitespace();
    for token in ["inspect", "browser", "checkbox"] {
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case(token)) {
            return Ok(None);
        }
    }
    if message.trim().contains(['\r', '\n']) {
        return Err(STOP);
    }
    let id = words.next().and_then(|x| x.strip_prefix('#')).ok_or(STOP)?;
    if id.len() > 64
        || !id.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(STOP);
    }
    let checked = match (words.next(), words.next()) {
        (Some("checked"), None) => true,
        (Some("unchecked"), None) => false,
        _ => return Err(STOP),
    };
    Ok(Some(Goal {
        id: id.into(),
        checked,
    }))
}

// Preflight reads document identity ONLY. On dispatch a single synchronous
// renderer evaluation resolves the user's exact ID, tests visibility and
// samples the native checked property. No event, stored handle or page write.
const PROBE: &str = r#"(id=>{
    if (window!==top || document.visibilityState!=='visible' || document.readyState!=='complete') return null;
    const entry=window.navigation?.currentEntry?.id, epoch=performance.timeOrigin;
    if(!entry || !(epoch>0)) return null;
    const doc={url:location.href,entry,epoch};
    if(id===null) return JSON.stringify(doc);
    if(document.querySelector('iframe,frame,dialog[open],[aria-modal=true],input[type=password],input[autocomplete=one-time-code],.g-recaptcha,.h-captcha,.cf-turnstile')) return null;
    const matches=document.querySelectorAll('#'+id);
    if(matches.length!==1) return null;
    const el=matches[0];
    if(!(el instanceof HTMLInputElement) || el.id!==id || el.type!=='checkbox' || !el.isConnected || el.indeterminate || el.matches(':disabled') || el.closest('[hidden],[inert],[aria-hidden=true],[aria-disabled=true]') || !el.checkVisibility({opacityProperty:true,visibilityProperty:true})) return null;
    const box=el.getBoundingClientRect(),x=box.left+box.width/2,y=box.top+box.height/2;
    if(box.width<2 || box.height<2 || document.elementFromPoint(x,y)!==el) return null;
    const checked=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'checked').get.call(el);
    return JSON.stringify({...doc,id:el.id,checked});
})(__ID__)"#;
fn script(id: Option<&str>) -> String {
    PROBE.replace(
        "__ID__",
        &serde_json::to_string(&id).expect("string or null"),
    )
}

#[derive(Debug, PartialEq)]
struct Native {
    ticket: u64,
    label: String,
    hwnd: u64,
    url: String,
}
#[derive(Debug, PartialEq)]
pub(crate) struct Document {
    native: Native,
    entry: String,
    epoch: serde_json::Number,
}
impl Document {
    fn decode(native: Native, raw: &str, id: Option<&str>) -> Option<(Self, Option<bool>)> {
        if raw.len() > 16384 {
            return None;
        }
        let v = serde_json::from_str::<serde_json::Value>(raw).ok()?;
        let o = v.as_object()?;
        if o.len() != if id.is_some() { 5 } else { 3 } || v["url"].as_str()? != native.url {
            return None;
        }
        let entry = v["entry"].as_str()?;
        if entry.is_empty() || entry.len() > 128 || v["epoch"].as_f64()? <= 0. {
            return None;
        }
        let state = if let Some(id) = id {
            if v["id"].as_str()? != id {
                return None;
            }
            Some(v["checked"].as_bool()?)
        } else {
            None
        };
        Some((
            Self {
                native,
                entry: entry.into(),
                epoch: v["epoch"].as_number()?.clone(),
            },
            state,
        ))
    }
}

pub(crate) struct Bound {
    doc: Document,
    goal: Goal,
    pub(crate) contract: SurfaceContract,
}
impl Bound {
    fn new(doc: Document, goal: Goal, nonce: String) -> Self {
        // The opaque run ID indexes this single immutable binding by ownership;
        // no page or model can supply a scope, a sequence or a fact map.
        let contract = SurfaceContract {
            scope: nonce,
            tool: "browser.act".into(),
            read: ToolArguments::from([(
                "action".into(),
                Value::String("inspect_interactive".into()),
            )]),
            steps: vec![],
            goal: ToolArguments::from([("checked".into(), Value::Bool(goal.checked))]),
        };
        Self {
            doc,
            goal,
            contract,
        }
    }
    pub(crate) fn report(
        &self,
        session: &inbharat_harness_core::Session,
    ) -> inbharat_harness_core::HarnessResult<String> {
        use inbharat_harness_core::EventData;
        let last = session
            .events()
            .iter()
            .rev()
            .find_map(|event| match &event.data {
                EventData::StepEnd { reason } => Some(reason.as_str()),
                _ => None,
            });
        if last != Some("surface07_goal_verified") {
            return Err(inbharat_harness_core::Failure::invalid(
                "browser.verify",
                STOP,
            ));
        }
        let state = if self.goal.checked {
            "checked"
        } else {
            "unchecked"
        };
        Ok(format!(
            "At inspection, the managed page reported checkbox #{} as {state}. No input sent.",
            self.goal.id
        ))
    }
    fn receipt(&self, doc: Document, checked: bool) -> Option<ToolOutput> {
        if doc != self.doc {
            return None;
        }
        let facts = serde_json::json!({"checked":checked}).to_string();
        let text =
            serde_json::json!({"observed_checked":checked,"input_delivered":false}).to_string();
        Some(ToolOutput {
            value: Value::String(text.clone()),
            model_content: text,
            presentation: BTreeMap::from([
                ("kind".into(), "browser".into()),
                ("surface05".into(), "read".into()),
                ("surface06_scope".into(), self.contract.scope.clone()),
                // Run budget is one real call; no second sample/replay can advance it.
                ("surface06_seq".into(), "1".into()),
                ("surface06_facts".into(), facts),
            ]),
        })
    }
}

// Native adapter
use super::{eval_bridge, BrowserStateHolder, BROWSER_WORKSPACE_LABEL};
use tauri::Manager;
fn native(app: &tauri::AppHandle, state: &BrowserStateHolder) -> Option<Native> {
    let ticket = state.lifecycle.ticket().ok()?;
    #[cfg(windows)]
    if !app.state::<crate::DesktopVaultState>().is_unlocked_mirror() {
        return None;
    }
    let label = state.session.lock().ok()?.as_ref()?.window_label.clone();
    #[cfg(windows)]
    if label == crate::browser_dock::LABEL {
        if !crate::browser_dock::primary_selected(state) {
            return None;
        }
        crate::browser_dock::check_primary(app, state).ok()?;
    }
    if !matches!(
        label.as_str(),
        BROWSER_WORKSPACE_LABEL | crate::browser_dock::LABEL
    ) {
        return None;
    }
    let view = app.get_webview_window(&label)?;
    if !view.is_visible().ok()? || view.is_minimized().ok()? {
        return None;
    }
    let hwnd = identity(&view)?;
    let url = view.url().ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().len() > 8192
    {
        return None;
    }
    state.lifecycle.check(ticket).ok()?;
    Some(Native {
        ticket,
        label,
        hwnd,
        url: url.to_string(),
    })
}
#[cfg(windows)]
fn identity(view: &tauri::WebviewWindow) -> Option<u64> {
    let id = view.hwnd().ok()?.0 as usize as u64;
    (id != 0).then_some(id)
}
#[cfg(not(windows))]
fn identity(_: &tauri::WebviewWindow) -> Option<u64> {
    None
}

fn sample(
    app: &tauri::AppHandle,
    state: &BrowserStateHolder,
    bound: Option<&Bound>,
) -> Option<(Document, Option<bool>)> {
    let _navigation = state.navigation.try_lock().ok()?;
    let before = native(app, state)?;
    if bound.is_some_and(|b| b.doc.native != before) {
        return None;
    }
    let id = bound.map(|b| b.goal.id.as_str());
    let raw = eval_bridge(app, &before.label, &script(id)).ok()?;
    if native(app, state)? != before {
        return None;
    }
    Document::decode(before, &raw, id)
}
impl Bound {
    pub(crate) fn bind(
        app: &tauri::AppHandle,
        state: &BrowserStateHolder,
        goal: Goal,
    ) -> Result<Self, String> {
        let (doc, _) = sample(app, state, None).ok_or(STOP)?;
        Ok(Self::new(doc, goal, uuid::Uuid::new_v4().to_string()))
    }
    pub(crate) fn inspect(
        &self,
        app: &tauri::AppHandle,
        state: &BrowserStateHolder,
        args: &ToolArguments,
    ) -> Option<ToolOutput> {
        if args != &self.contract.read {
            return None;
        }
        let (doc, checked) = sample(app, state, Some(self))?;
        self.receipt(doc, checked?)
    }
}

// Extend the same native lease and document binding to the shared action driver.
#[path = "operator07x.rs"]
pub(crate) mod operator;
pub(crate) enum Lane {
    Observe(Bound),
    Edit { doc: Document, run: operator::Run },
}
impl Lane {
    pub(crate) fn edit(
        app: &tauri::AppHandle,
        state: &BrowserStateHolder,
        intent: operator::Intent,
        facts: &[String],
    ) -> Result<Self, String> {
        let (doc, _) = sample(app, state, None).ok_or(operator::HOLD)?;
        let binding = serde_json::json!({"url":doc.native.url,"entry":doc.entry,"epoch":doc.epoch});
        let run = operator::Run::create(intent, binding, uuid::Uuid::new_v4().to_string(), facts)
            .ok_or(operator::HOLD)?;
        Ok(Self::Edit { doc, run })
    }
    pub(crate) fn contract(&self) -> &SurfaceContract {
        match self {
            Self::Observe(b) => &b.contract,
            Self::Edit { run, .. } => &run.contract,
        }
    }
    pub(crate) fn report(
        &self,
        session: &inbharat_harness_core::Session,
    ) -> inbharat_harness_core::HarnessResult<String> {
        match self {
            Self::Observe(b) => b.report(session),
            Self::Edit { run, .. } => run.report(session),
        }
    }
    pub(crate) fn execute(
        &self,
        app: &tauri::AppHandle,
        state: &BrowserStateHolder,
        args: &ToolArguments,
        cancel: &inbharat_harness_core::CancellationToken,
    ) -> Option<ToolOutput> {
        match self {
            Self::Observe(b) => b.inspect(app, state, args),
            Self::Edit { doc, run } => run.dispatch(args, |script| {
                let _nav = state.navigation.try_lock().ok()?;
                if native(app, state)? != doc.native {
                    return None;
                }
                cancel.check("browser.operator.dispatch").ok()?;
                let raw = eval_bridge(app, &doc.native.label, script).ok()?;
                if native(app, state)? != doc.native {
                    return None;
                }
                Some(raw)
            }),
        }
    }
}
