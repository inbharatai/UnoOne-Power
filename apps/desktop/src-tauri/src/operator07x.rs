#![allow(dead_code)]
//! Host-owned profile slots. No selectors, values, script or goal predicates from the model.
use inbharat_harness_core::{
    runtime::{SurfaceContract, SurfaceStep},
    ToolArguments, ToolOutput, Value,
};
use serde_json::{json, Value as J};
use std::{collections::BTreeMap, sync::Mutex};
#[path = "grounded09.rs"]
pub(crate) mod grounded;
pub(crate) const HOLD:&str="Browser edit not verified. Check the current form before continuing; some fields may already have changed. No submit action was requested by this route.";
const JS: &str = include_str!("operator07x.js");
#[derive(Clone)]
pub(crate) enum Intent {
    Saved,
    Toggle(String, bool),
    Fields(Vec<J>),
}
pub(crate) fn intent(text: &str) -> Option<Intent> {
    parse_intent(
        text,
        std::env::var("UNOONE_GROUNDED09").as_deref() == Ok("1"),
    )
}
// Split only outside quoted literals. Never salvage a valid prefix of a bad plan.
fn clauses(raw: &str) -> Option<Vec<&str>> {
    if raw.len() > 4096 || raw.chars().any(char::is_control) {
        return None;
    }
    let low = raw.to_ascii_lowercase();
    let mut parts = Vec::new();
    let mut quoted = false;
    let mut start = 0;
    for (i, c) in raw.char_indices() {
        if i < start {
            continue;
        }
        if c == '"' {
            quoted = !quoted;
            continue;
        }
        if quoted {
            continue;
        }
        if let Some(sep) = [
            ", and then ",
            ", then ",
            ", and ",
            " and then ",
            " and ",
            " then ",
            ",",
            ";",
        ]
        .into_iter()
        .find(|sep| low[i..].starts_with(*sep))
        {
            parts.push(raw[start..i].trim());
            start = i + sep.len();
        }
    }
    parts.push(raw[start..].trim());
    (!quoted && parts.len() <= 16).then_some(parts)
}
fn iso_date(s: &str) -> bool {
    if s.len() != 10
        || !s.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
    {
        return false;
    }
    let y = s[..4].parse::<u32>().unwrap();
    let d = s[8..].parse::<u32>().unwrap();
    let days = match &s[5..7] {
        "02" if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        "02" => 28,
        "04" | "06" | "09" | "11" => 30,
        "01" | "03" | "05" | "07" | "08" | "10" | "12" => 31,
        _ => return false,
    };
    y > 0 && (1..=days).contains(&d)
}
fn quoted_value(s: &str) -> Option<&str> {
    let v = s.strip_prefix('"')?.strip_suffix('"')?;
    (!v.trim().is_empty() && v.len() <= 160 && !v.contains('"')).then_some(v)
}
fn field_edit(part: &str) -> Option<J> {
    let (verb, rest) = part.split_once(' ')?;
    let lower = rest.to_ascii_lowercase();
    let (field, literal) = match verb.to_ascii_lowercase().as_str() {
        "set" | "fill" | "populate" | "update" | "change" => {
            let sep = if matches!(
                verb.to_ascii_lowercase().as_str(),
                "set" | "change" | "update"
            ) {
                " to "
            } else {
                " with "
            };
            let i = lower.find(sep)?;
            let name = &lower[..i];
            let name = if verb.eq_ignore_ascii_case("fill") {
                name.strip_prefix("in ").unwrap_or(name)
            } else {
                name
            };
            (name, &rest[i + sep.len()..])
        }
        "enter" | "type" | "put" | "write" => {
            let end = if let Some(v) = rest.strip_prefix('"') {
                v.find('"')? + 2
            } else {
                rest.find(' ')?
            };
            let tail = &lower[end..];
            (
                tail.strip_prefix(" in ")
                    .or_else(|| tail.strip_prefix(" into "))?,
                &rest[..end],
            )
        }
        _ => return None,
    };
    let field = field.strip_prefix("the ").unwrap_or(field);
    // Only explicit numeric control nouns; no inference from a bare number.
    for (suffix, kind) in [(" slider", "range"), (" number field", "number")] {
        if let Some(name) = field.strip_suffix(suffix) {
            let label = quoted_value(name).unwrap_or(name);
            let value = quoted_value(literal).unwrap_or(literal);
            let digits = value.strip_prefix('-').unwrap_or(value);
            let mut parts = digits.split('.');
            let numeric = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
            if !safe_name(label)
                || value.len() > 32
                || !numeric(parts.next()?)
                || parts.next().is_some_and(|part| !numeric(part))
                || parts.next().is_some()
            {
                return None;
            }
            return Some(json!({"kind":kind,"label":label,"value":value}));
        }
    }
    let label = [
        " field",
        " text box",
        " textbox",
        " text area",
        " textarea",
        " input",
    ]
    .into_iter()
    .find_map(|suffix| field.strip_suffix(suffix))
    .unwrap_or(field);
    let explicit_text = field.ends_with(" box")
        || field.ends_with("textbox")
        || field.ends_with(" area")
        || field.ends_with("textarea");
    let label = quoted_value(label).unwrap_or(label);
    if !safe_name(label) {
        return None;
    }
    let value = quoted_value(literal).unwrap_or(literal);
    let kind = if !explicit_text && iso_date(value) {
        "date"
    } else {
        quoted_value(literal)?;
        if label.split_whitespace().any(|w| w == "date") {
            return None;
        }
        if explicit_text {
            "text"
        } else {
            match label {
                "email" | "email address" | "e-mail" | "e-mail address" => "email",
                "phone" | "phone number" | "mobile" | "mobile number" | "telephone"
                | "telephone number" => "tel",
                _ => "text",
            }
        }
    };
    Some(json!({"kind":kind,"label":label,"value":value}))
}
fn safe_name(x: &str) -> bool {
    !x.is_empty()
        && x.trim() == x
        && x.len() <= 72
        && x.chars().all(|c| c.is_alphanumeric() || " -_".contains(c))
        && !x.split_whitespace().any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "submit" | "upload" | "send" | "click" | "delete"
            )
        })
}
pub(crate) fn parse_intent(text: &str, grounded: bool) -> Option<Intent> {
    let plain = text.trim().trim_end_matches('.').to_lowercase();
    let s = plain.strip_prefix("please ").unwrap_or(&plain);
    let s = s.strip_suffix(" without submitting").unwrap_or(s);
    if [
        "fill this form",
        "fill out this form",
        "complete this form",
        "fill the form",
        "fill in this form",
    ]
    .iter()
    .any(|p| {
        s.strip_prefix(p).is_some_and(|tail| {
            matches!(
                tail,
                " using my saved details"
                    | " with my saved details"
                    | " using my saved profile"
                    | " with my saved information"
            )
        })
    }) {
        return Some(Intent::Saved);
    }
    // Direct, labelled choices don't read the Vault. Preserve option case and never
    // infer an effect from a free-form trailing clause.
    let raw = text.trim().trim_end_matches('.');
    let raw = if plain.starts_with("please ") {
        raw.get(7..)?
    } else {
        raw
    };
    let raw = if raw.to_ascii_lowercase().ends_with(" without submitting") {
        raw.get(..raw.len() - 19)?
    } else {
        raw
    };
    let mut actions = Vec::new();
    let parts = if grounded {
        clauses(raw)?
    } else {
        raw.split(" and ").collect()
    };
    for part in parts {
        let low = part.to_ascii_lowercase();
        let mut row = None;
        for (start, end, kind, v) in [
            ("check ", " checkbox", "checkbox", "true"),
            ("uncheck ", " checkbox", "checkbox", "false"),
            ("tick ", " checkbox", "checkbox", "true"),
            ("untick ", " checkbox", "checkbox", "false"),
            ("choose ", " radio button", "radio", "true"),
            ("select ", " radio button", "radio", "true"),
        ] {
            if let Some(x) = low.strip_prefix(start).and_then(|x| x.strip_suffix(end)) {
                let x = x.strip_prefix("the ").unwrap_or(x);
                let label = quoted_value(x).unwrap_or(x);
                if safe_name(label) {
                    row = Some(json!({"kind":kind,"label":label,"value":v}));
                }
            }
        }
        if grounded && row.is_none() {
            for (prefix, value) in [
                ("turn on ", "true"),
                ("turn off ", "false"),
                ("enable ", "true"),
                ("disable ", "false"),
                ("check ", "true"),
                ("uncheck ", "false"),
                ("tick ", "true"),
                ("untick ", "false"),
                ("mark ", "true"),
                ("clear ", "false"),
            ] {
                if let Some(rest) = low.strip_prefix(prefix) {
                    let rest = rest.strip_prefix("the ").unwrap_or(rest);
                    let name = ["checkbox", "check box", "switch", "toggle"]
                        .into_iter()
                        .find_map(|noun| {
                            rest.strip_suffix(noun)
                                .and_then(|n| n.strip_suffix(' '))
                                .or_else(|| rest.strip_prefix(noun)?.strip_prefix(" labeled "))
                        });
                    if let Some(name) = name {
                        let label = quoted_value(name).unwrap_or(name);
                        if safe_name(label) {
                            row = Some(json!({"kind":"checkbox","label":label,"value":value}));
                        }
                    }
                }
            }
            if row.is_none() {
                row = field_edit(part);
            }
        }
        let choice = if grounded {
            ["select ", "choose ", "pick "]
                .into_iter()
                .find(|prefix| low.starts_with(*prefix))
        } else {
            low.starts_with("select ").then_some("select ")
        };
        if let Some(prefix) = choice {
            let rest = &part[prefix.len()..];
            let key = if grounded { &low[prefix.len()..] } else { rest };
            if let Some(i) = key.rfind(" from ") {
                if row.is_some() {
                    return None;
                }
                let value = &rest[..i];
                let label = &key[i + " from ".len()..];
                let label = label.strip_prefix("the ").unwrap_or(label);
                let label = label
                    .strip_suffix(" dropdown")
                    .or_else(|| grounded.then(|| label.strip_suffix(" drop-down")).flatten())
                    .unwrap_or(label);
                let label = if grounded {
                    quoted_value(label).unwrap_or(label)
                } else {
                    label
                };
                if safe_name(label)
                    && (safe_name(value) || grounded && quoted_value(value).is_some())
                {
                    let value = quoted_value(value).unwrap_or(value);
                    row = Some(json!({"kind":"select","label":label,"value":value}));
                }
            } else if grounded && row.is_none() {
                let key = key.strip_prefix("the ").unwrap_or(key);
                let label = key
                    .strip_suffix(" radio option")
                    .or_else(|| key.strip_suffix(" radio button"))
                    .or_else(|| key.strip_prefix("radio button labeled "))?;
                let label = quoted_value(label).unwrap_or(label);
                if safe_name(label) {
                    row = Some(json!({"kind":"radio","label":label,"value":"true"}));
                }
            }
        }
        let row = row?;
        if grounded
            && actions
                .iter()
                .any(|prior: &J| prior["label"] == row["label"])
        {
            return None;
        }
        actions.push(row);
    }
    if actions.len() == 1 && actions[0]["kind"] == "checkbox" {
        return Some(Intent::Toggle(
            actions[0]["label"].as_str()?.into(),
            actions[0]["value"] == "true",
        ));
    }
    (1..=16)
        .contains(&actions.len())
        .then_some(Intent::Fields(actions))
}
// Only owner-confirmed, explicitly page-scoped form preferences; not raw memories.
fn plan(intent: Intent, url: &str, facts: &[String]) -> Option<(Vec<J>, bool)> {
    if let Intent::Fields(rows) = intent {
        return Some((rows, false));
    }
    if let Intent::Toggle(label, on) = intent {
        return Some((
            vec![json!({"label":label,"kind":"checkbox","value":on.to_string()})],
            false,
        ));
    }
    if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1:") {
        return None;
    }
    let prefix = format!("For {url} | ");
    let mut rows = Vec::new();
    for raw in facts.iter().filter_map(|f| f.strip_prefix(&prefix)) {
        let (kind, pair) = raw.split_once(' ')?;
        let (label, value) = pair.split_once(": ")?;
        if !matches!(
            kind,
            "text" | "email" | "tel" | "select" | "radio" | "checkbox" | "date"
        ) || label.trim().is_empty()
            || label.len() > 72
            || value.is_empty()
            || value.len() > 160
            || raw.chars().any(char::is_control)
            || rows.iter().any(|r: &J| {
                r["label"]
                    .as_str()
                    .is_some_and(|v| v.eq_ignore_ascii_case(label))
            })
        {
            return None;
        }
        rows.push(json!({"kind":kind,"label":label,"value":value}));
    }
    (1..=16).contains(&rows.len()).then_some((rows, true))
}
fn state(n: usize) -> ToolArguments {
    ToolArguments::from([("verified_prefix".into(), Value::Integer(n as i64))])
}
fn slot(i: usize) -> ToolArguments {
    Value::parse_json(&json!({"action":"fill_form","fields":[{"selector":format!("slot{}",i+1),"value":"approved"}]}).to_string()).unwrap().as_object().unwrap().clone()
}
#[derive(Default)]
struct Cursor {
    seq: u64,
    observed: usize,
    index: usize,
    pending: bool,
    held: bool,
    ready: bool,
    reconcile: bool,
}
pub(crate) struct Run {
    doc: J,
    rows: Vec<J>,
    whole: bool,
    cursor: Mutex<Cursor>,
    receipt: Option<Box<dyn Fn(usize, bool) -> bool + Send + Sync>>,
    pub(crate) contract: SurfaceContract,
}
impl Run {
    pub(crate) fn create(intent: Intent, doc: J, scope: String, facts: &[String]) -> Option<Self> {
        let (rows, whole) = plan(intent, doc["url"].as_str()?, facts)?;
        let contract = SurfaceContract {
            scope,
            tool: "browser.act".into(),
            read: ToolArguments::from([(
                "action".into(),
                Value::String("inspect_interactive".into()),
            )]),
            steps: (0..rows.len())
                .map(|i| SurfaceStep {
                    before: state(i),
                    arguments: slot(i),
                    after: state(i + 1),
                })
                .collect(),
            goal: state(rows.len()),
        };
        Some(Self {
            doc,
            rows,
            whole,
            cursor: Mutex::default(),
            receipt: None,
            contract,
        })
    }
    // Offer descriptors only for a freshly verified inventory. Values and opaque
    // document identity are deliberately absent. Never use these as authority.
    pub(crate) fn observed_controls(&self) -> Option<Vec<(String, String)>> {
        let cursor = self.cursor.lock().ok()?;
        if cursor.held || !cursor.ready || cursor.pending || cursor.seq == 0 {
            return None;
        }
        self.rows
            .get(..cursor.observed)?
            .iter()
            .map(|r| {
                Some((
                    r["label"].as_str()?.to_owned(),
                    r["kind"].as_str()?.to_owned(),
                ))
            })
            .collect()
    }
    // Resolve only an explicit single label in a host-owned objective. No
    // authority from the prompt or renderer. Never switch a pending input.
    pub(crate) fn exact_observed_target(&self, objective: &str) -> Option<usize> {
        let controls = self.observed_controls()?;
        let normalize = |s: &str| {
            s.split(|c: char| !c.is_alphanumeric())
                .filter(|w| !w.is_empty())
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
        };
        let words = normalize(objective);
        let mut hits = controls.iter().enumerate().filter(|(_, (label, _))| {
            let key = normalize(label);
            !key.is_empty() && words.windows(key.len()).any(|w| w == key.as_slice())
        });
        let (index, _) = hits.next()?;
        let c = self.cursor.lock().ok()?;
        (hits.next().is_none()
            && !c.held
            && c.ready
            && !c.pending
            && !c.reconcile
            && index == c.index)
            .then_some(index + 1)
    }
    pub(crate) fn binding(&self) -> (String, usize) {
        (
            json!([self.doc["url"], self.whole, self.rows]).to_string(),
            self.rows.len(),
        )
    }
    pub(crate) fn resume(
        &mut self,
        n: usize,
        uncertain: bool,
        hook: impl Fn(usize, bool) -> bool + Send + Sync + 'static,
    ) -> Option<()> {
        if n > self.rows.len() || uncertain && n == self.rows.len() || self.receipt.is_some() {
            return None;
        }
        let c = self.cursor.get_mut().ok()?;
        if c.seq != 0 || c.pending || c.held {
            return None;
        }
        c.index = n;
        c.reconcile = uncertain;
        self.contract.steps.drain(0..n);
        self.receipt = Some(Box::new(hook));
        Some(())
    }
    pub(crate) fn dispatch(
        &self,
        args: &ToolArguments,
        mut eval: impl FnMut(&str) -> Option<String>,
    ) -> Option<ToolOutput> {
        let mut c = self.cursor.lock().ok()?;
        if c.held {
            return None;
        }
        c.held = true; // errors consume the attempt, never replay an uncertain edit
        let read = args == &self.contract.read;
        let n = c.index + usize::from(c.pending);
        let mut q = json!({"doc":self.doc,"plan":self.rows,"whole":self.whole,"frontier":n});
        if !read {
            if c.pending || !c.ready || c.index >= c.observed || slot(c.index) != *args {
                return None;
            }
            if c.reconcile {
                q["verifyOnly"] = json!(true)
            } else if self.receipt.as_ref().is_some_and(|f| !f(c.index, true)) {
                return None;
            }
            q["index"] = json!(c.index)
        }
        // A retry is only a fresh inspection for a not-yet-delivered next
        // field. Each eval re-enters the native document and cancellation
        // guards. No retry on transport error, prefix drift or uncertain input.
        let script = format!("{JS}({q})");
        let mut delays = [40, 80, 160, 240, 320].into_iter();
        let v = loop {
            let raw = eval(&script)?;
            if raw.len() > 4096 {
                return None;
            }
            let v: J = serde_json::from_str(&raw).ok()?;
            if v["ok"] != true {
                return None;
            }
            if !read {
                break v;
            }
            let matches = v["matches"].as_array()?;
            if matches.len() != self.rows.len()
                || !matches.iter().all(J::is_boolean)
                || !matches.get(..n)?.iter().all(|x| x == true)
            {
                return None;
            }
            let observed = match v.get("observed") {
                Some(count) => usize::try_from(count.as_u64()?).ok()?,
                None => matches.len(), // strict whole-inventory adapter
            };
            if observed < n || observed > matches.len() {
                return None;
            }
            if observed == n && n < matches.len() {
                if c.reconcile || n == 0 || matches[n] != false {
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(delays.next()?));
                continue;
            }
            c.observed = observed;
            break v;
        };
        let mut p = BTreeMap::from([
            ("kind".into(), "browser".into()),
            ("surface06_scope".into(), self.contract.scope.clone()),
            (
                "surface05".into(),
                if read { "read" } else { "input" }.into(),
            ),
        ]);
        let text = if read {
            let matches = v["matches"].as_array()?;
            if n == matches.len() && v["valid"] != true {
                return None;
            }
            if c.reconcile && matches.get(c.index)?.as_bool() != Some(true) {
                return None;
            }
            if c.pending {
                if self.receipt.as_ref().is_some_and(|f| !f(n, false)) {
                    return None;
                }
                c.reconcile = false;
            }
            c.index = n;
            c.pending = false;
            c.seq += 1;
            c.ready = n < matches.len();
            p.insert("surface06_seq".into(), c.seq.to_string());
            p.insert(
                "surface06_facts".into(),
                json!({"verified_prefix":n}).to_string(),
            );
            p.insert("surface_reading".into(), format!("checked:{n}"));
            if c.ready {
                format!("Verified {n}/{}. Next approved field: slot{}. Use fill_form for this slot only with value approved, then inspect_interactive.",matches.len(),n+1)
            } else {
                "All field states checked. Stop.".into()
            }
        } else {
            if v["sent"].as_bool()? && c.reconcile {
                return None;
            }
            c.ready = false;
            c.pending = true;
            "Field processed. Call inspect_interactive for independent readback.".into()
        };
        c.held = false;
        Some(ToolOutput {
            value: Value::String(text.clone()),
            model_content: text,
            presentation: p,
        })
    }
    pub(crate) fn report(
        &self,
        s: &inbharat_harness_core::Session,
    ) -> inbharat_harness_core::HarnessResult<String> {
        let ok = s.events().iter().rev().find_map(|e| match &e.data {
            inbharat_harness_core::EventData::StepEnd { reason } => Some(reason.as_str()),
            _ => None,
        }) == Some("surface07_goal_verified");
        if !ok
            || !self
                .cursor
                .lock()
                .is_ok_and(|c| !c.held && !c.pending && c.index == self.rows.len())
        {
            return Err(inbharat_harness_core::Failure::invalid(
                "browser.readback",
                HOLD,
            ));
        }
        Ok(format!("Verified {} requested field state(s) on the managed page. No submit action was issued.",self.rows.len()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_numeric_control_only() {
        let prompt = "Set Pulse slider to 8 and set Loops number field to 3";
        assert!(parse_intent(prompt, false).is_none());
        let Some(Intent::Fields(rows)) = parse_intent(prompt, true) else {
            panic!()
        };
        assert_eq!(rows[0], json!({"kind":"range","label":"pulse","value":"8"}));
        assert_eq!(
            rows[1],
            json!({"kind":"number","label":"loops","value":"3"})
        );
        for bad in [
            "set Pulse to 8",
            "set Pulse slider to NaN",
            "set Pulse slider to 1e5",
            "set Pulse slider to 3.4.5",
            "set Pulse slider to 1 and submit",
        ] {
            assert!(parse_intent(bad, true).is_none());
        }
    }
    #[test]
    fn grounded_literal_and_date() {
        let prompt = r#"Please enter "Sand and sun in May" in the Notes field, then set Start date to 2028-02-29 AND select "Arts and Crafts" from Team dropdown and check Alerts checkbox without submitting."#;
        assert!(parse_intent(prompt, false).is_none());
        let Some(Intent::Fields(rows)) = parse_intent(prompt, true) else {
            panic!()
        };
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[0],
            json!({"label":"notes","kind":"text","value":"Sand and sun in May"})
        );
        assert_eq!(
            rows[1],
            json!({"label":"start date","kind":"date","value":"2028-02-29"})
        );
        assert_eq!(rows[2]["value"], "Arts and Crafts");
        assert_eq!(rows[3]["kind"], "checkbox");
        assert!(
            matches!(parse_intent(r#"Type "A, B; then C" into Title and fill the Notes field with "Go in and out""#,true),Some(Intent::Fields(f)) if f.len()==2)
        );
    }
    #[test]
    fn typed_controls() {
        let Some(Intent::Fields(rows)) = parse_intent(
            r#"Fill in the Email field with "abc@example.test", write "(012) 345" into Phone, pick "A and B" from the "Group" drop-down, then mark the Contact check box and choose Standard radio option"#,
            true,
        ) else {
            panic!()
        };
        assert_eq!(
            rows.iter()
                .map(|v| v["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["email", "tel", "select", "checkbox", "radio"]
        );
        assert_eq!(rows[2]["value"], "A and B");
        assert_eq!(rows[3]["label"], "contact");
        assert!(parse_intent("Pick Standard from Group and send", true).is_none());
    }
    #[test]
    fn no_partial_intent() {
        for bad in [
            r#"enter "hello in Notes field"#,
            r#"enter "ok" in Notes and upload a file"#,
            r#"set Notes to "ok" and submit"#,
            "set Start date to 2027-02-29",
            "set Start date to tomorrow",
            r#"set Name to "A";set name to "B""#,
            r#"enter "A" in Name field then click Save"#,
            "upload file",
            "check Submit checkbox",
            r#"set Date to "2024-13-01""#,
        ] {
            assert!(parse_intent(bad, true).is_none(), "{bad}");
        }
    }
    #[test]
    fn natural() {
        assert!(matches!(
            intent("Please fill this form using my saved details."),
            Some(Intent::Saved)
        ));
        assert!(matches!(
            intent("Uncheck the Alerts checkbox"),
            Some(Intent::Toggle(_, false))
        ));
        assert!(intent("Fill this form using my saved details and submit").is_none());
    }
    #[test]
    fn combined() {
        assert!(
            matches!(intent("Select Pune from City and choose Evening radio button and uncheck the Marketing checkbox"),Some(Intent::Fields(f)) if f.len()==3)
        );
        assert!(intent("Check Alerts checkbox and submit").is_none());
    }
    #[test]
    fn grant() {
        let s = "https://form.test/";
        let row = format!("For {s} | text Name: Sample");
        assert!(plan(Intent::Saved, s, &[row.clone()]).is_some());
        assert!(plan(Intent::Saved, "https://form.test/b", &[row.clone()]).is_none());
        assert!(plan(Intent::Saved, s, &[row.clone(), row]).is_none())
    }
    #[test]
    fn consume() {
        let r = Run::create(
            Intent::Toggle("alerts".into(), true),
            json!({"url":"https://test/"}),
            "test".into(),
            &[],
        )
        .unwrap();
        assert!(r
            .dispatch(&r.contract.read, |_| Some(
                json!({"ok":true,"matches":[false]}).to_string()
            ))
            .is_some());
        assert!(r.dispatch(&slot(0), |_| None).is_none());
        assert!(r.dispatch(&slot(0), |_| panic!()).is_none());
    }
}
#[cfg(test)]
mod resume08 {
    use super::*;
    fn pair() -> Run {
        Run::create(
            parse_intent(r#"Check Extra checkbox then enter "A" in Notes"#, true).unwrap(),
            json!({"url":"https://test/"}),
            "pair".into(),
            &[],
        )
        .unwrap()
    }
    #[test]
    fn appearance_retries_reads_not_input() {
        let mut r = pair();
        let receipts = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = receipts.clone();
        r.resume(0, false, move |n, p| {
            seen.lock().unwrap().push((n, p));
            true
        })
        .unwrap();
        let inspect = |observed, first| {
            Some(json!({"ok":true,"observed":observed,"matches":[first,false]}).to_string())
        };
        r.dispatch(&r.contract.read, |_| inspect(1, false)).unwrap();
        assert_eq!(r.observed_controls().unwrap().len(), 1);
        r.dispatch(&slot(0), |_| {
            Some(json!({"ok":true,"sent":true}).to_string())
        })
        .unwrap();
        let mut calls = 0;
        r.dispatch(&r.contract.read, |script| {
            calls += 1;
            assert!(!script.contains("\"index\":"));
            inspect(calls, true)
        })
        .unwrap();
        assert_eq!(calls, 2);
        assert_eq!(r.observed_controls().unwrap().len(), 2);
        assert_eq!(*receipts.lock().unwrap(), vec![(0, true), (1, false)]);
        assert!(r.dispatch(&slot(0), |_| panic!()).is_none());
    }
    #[test]
    fn no_wait_on_stale_or_uncertain() {
        for (uncertain, first) in [(false, false), (true, true)] {
            let mut r = pair();
            r.resume(1, uncertain, |_, _| panic!()).unwrap();
            let mut calls = 0;
            assert!(r
                .dispatch(&r.contract.read, |_| {
                    calls += 1;
                    Some(json!({"ok":true,"observed":1,"matches":[first,false]}).to_string())
                })
                .is_none());
            assert_eq!(calls, 1);
            assert!(r.dispatch(&slot(1), |_| panic!()).is_none());
        }
    }
    #[test]
    fn no_replay_if_uncertain_and_missing() {
        let mut r = Run::create(
            Intent::Toggle("a".into(), true),
            json!({"url":"https://test/"}),
            "test".into(),
            &[],
        )
        .unwrap();
        r.resume(0, true, |_, _| panic!()).unwrap();
        assert!(r
            .dispatch(&r.contract.read, |_| Some(
                json!({"ok":true,"matches":[false],"valid":true}).to_string()
            ))
            .is_none());
        assert!(r.dispatch(&slot(0), |_| panic!()).is_none())
    }
    #[test]
    fn verified_prefix_must_still_be_present() {
        let mut r = Run::create(
            Intent::Toggle("a".into(), true),
            json!({"url":"https://test/"}),
            "test".into(),
            &[],
        )
        .unwrap();
        r.resume(1, false, |_, _| panic!()).unwrap();
        assert!(r.contract.steps.is_empty());
        assert!(r
            .dispatch(&r.contract.read, |_| Some(
                json!({"ok":true,"matches":[false],"valid":true}).to_string()
            ))
            .is_none())
    }
}
