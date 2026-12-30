//! Per-model-loop computer feedback. No text matching on page/model content.
//! A fresh observation permits replanning, NOT a credential, a permission,
//! or a certificate that the user's larger goal has been accomplished.
use crate::{Value, tools::ToolArguments};
use std::collections::BTreeMap;

#[derive(Default)]
pub(crate) struct Feedback {
    pending: Option<String>,
    observed: Option<String>,
    missed: Option<String>,
    visual: bool,
    unresolved: bool,
    assistance: bool,
    attempts: u8,
    nudged: bool,
    generation: u32,
    acted: bool,
    no_dom: bool,
    strict: bool,
    prior: Option<(String, String, String)>,
    unchanged: bool,
    progress: bool,
    eligible: bool,
    vetoed: bool,
}
fn surface(id: &str, args: &ToolArguments) -> Option<String> {
    match id {
        "browser.act" => Some("managed".into()),
        "computer.isolated_browser" => Some("isolated".into()),
        "computer.act" => Some(format!(
            "native:{}",
            args.get("window_id")
                .or_else(|| args.get("title"))
                .map(Value::to_canonical_json)
                .unwrap_or_default()
        )),
        _ => None,
    }
}
fn verb(args: &ToolArguments) -> &str {
    args.get("action").and_then(Value::as_str).unwrap_or("")
}
fn observe(id: &str, a: &ToolArguments) -> bool {
    matches!(
        (id, verb(a)),
        (
            "browser.act",
            "inspect_interactive" | "extract_page_text" | "extract_element_text"
        ) | ("computer.act", "describe_screen" | "read_text")
            | (
                "computer.isolated_browser",
                "snapshot" | "read" | "get_text"
            )
    )
}
fn input(id: &str, a: &ToolArguments) -> bool {
    matches!(
        (id, verb(a)),
        (
            "browser.act",
            "click" | "type" | "fill_form" | "scroll" | "recover_obstruction"
        ) | (
            "computer.isolated_browser",
            "click" | "type" | "select" | "press" | "scroll"
        ) | (
            "computer.act",
            "click"
                | "double_click"
                | "drag"
                | "press_key"
                | "type_text"
                | "scroll"
                | "click_text"
                | "recover_obstruction"
        )
    )
}
pub(crate) const HOLD: &str = "Outcome unverified. Inspect the current target before continuing. Do not repeat an uncertain action or submit again.";
fn signature(id: &str, a: &ToolArguments) -> String {
    let label = a
        .get("selector")
        .or_else(|| a.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!(
        "{:?}:{}:{}",
        surface(id, a),
        verb(a),
        label
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    )
}
impl Feedback {
    pub(crate) fn new(strict: bool) -> Self {
        Self {
            strict,
            ..Self::default()
        }
    }
    pub(crate) fn veto(&self, id: &str, a: &ToolArguments) -> Option<&'static str> {
        let key = surface(id, a)?;
        if self.assistance {
            return Some(
                "Manual help required. Stop for user authentication or challenge resolution.",
            );
        }
        if input(id, a) {
            if id == "browser.act"
                && self.no_dom
                && matches!(verb(a), "click" | "type" | "fill_form")
            {
                return Some(
                    "No DOM controls in this visual inventory. Describe the detached target window, check for activity, or wait and reinspect. Do not invent a selector.",
                );
            }
            if self.missed.as_ref().is_some_and(|x| x == &signature(id, a)) {
                return Some(
                    "Target previously failed. Do not hunt for the same label. Change strategy or report blocked.",
                );
            }
            if self.observed.as_ref() != Some(&key) {
                return Some(
                    "Observe this exact surface first: inspect_interactive, snapshot or describe_screen. Check whether activity is already in progress.",
                );
            }
        }
        if self.pending.is_some()
            && (input(id, a)
                || matches!(
                    verb(a),
                    "navigate"
                        | "open"
                        | "close_session"
                        | "open_folder"
                        | "open_system_app"
                        | "launch_app"
                        | "open_installed_app"
                        | "open_browser"
                        | "back"
                        | "forward"
                        | "reload"
                        | "close"
                        | "clear_session"
                        | "close_window"
                ))
        {
            return Some(HOLD);
        }
        None
    }
    pub(crate) fn observation_epoch(&self, id: &str, a: &ToolArguments) -> u32 {
        if observe(id, a) { self.generation } else { 0 }
    }
    pub(crate) fn after(
        &mut self,
        id: &str,
        a: &ToolArguments,
        meta: Option<&BTreeMap<String, String>>,
    ) -> Option<&'static str> {
        let key = surface(id, a)?;
        let status = meta.and_then(|m| m.get("surface05")).map(String::as_str);
        if matches!(
            verb(a),
            "navigate"
                | "reload"
                | "forward"
                | "back"
                | "open"
                | "close_session"
                | "close"
                | "open_folder"
                | "launch_app"
                | "open_browser"
                | "open_installed_app"
                | "open_system_app"
                | "close_window"
                | "clear_session"
        ) {
            self.observed = None;
            self.prior = None;
            self.progress = false;
        }
        if status == Some("assist") {
            self.assistance = true;
            return Some(
                "Stop for user assistance. Do not solve or dismiss authentication or challenges.",
            );
        }
        if status == Some("failed") || meta.is_none() {
            if input(id, a) {
                if matches!(verb(a), "click_text" | "click") {
                    self.missed = Some(signature(id, a));
                }
                self.eligible = false;
                self.progress = false;
                self.pending = Some(key);
                self.generation = self.generation.saturating_add(1);
            }
            self.unresolved = true;
            return Some(
                "No confirmed effect. Reinspect the same target; reassess the current activity instead of retrying a missing label. Do not resubmit.",
            );
        }
        if input(id, a) {
            self.progress = false;
            self.eligible = !matches!(verb(a), "recover_obstruction" | "scroll");
            self.acted = true;
            self.vetoed = false;
            self.missed = None;
            self.generation = self.generation.saturating_add(1);
            self.pending = Some(key);
            self.nudged = false;
            return Some(
                "Input is not goal evidence. Before another input inspect the same browser or read/describe the same window. Check the intended result, validation and blockers.",
            );
        }
        if observe(id, a) && matches!(status, Some("read" | "visual" | "board" | "geometry")) {
            if self.pending.as_ref().is_some_and(|p| p != &key) {
                return Some(
                    "Different surface. Reobserve the original target before another input.",
                );
            }
            if self.visual
                && id == "computer.act"
                && verb(a) == "read_text"
                && self.pending.is_some()
            {
                return Some(
                    "Text does not establish a graphical move. Use describe_screen on the same window.",
                );
            }
            // Host summaries exclude event IDs, timestamps, pointers and capture paths.
            // Difference is necessary in strict mode but never proof of a goal.
            let now = meta
                .and_then(|m| m.get("surface_reading"))
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .map(|x| (key.clone(), Value::Object(a.clone()).to_canonical_json(), x.clone()));
            // A new projection (e.g. page text instead of a control list) has
            // a different hash even when the screen did not move. Keep the
            // original pending input so a comparable read can still reconcile it.
            if self.strict && self.pending.is_some() && self.eligible {
                if let Some((_, projection, _)) = &self.prior {
                    if now.as_ref().is_none_or(|(_, mode, _)| mode != projection) {
                        return Some("Repeat the original read with the same options. Do not repeat the input.");
                    }
                }
            }
            if self.pending.is_some() {
                self.unchanged = now.is_some() && now == self.prior;
                if self.eligible {
                    self.progress =
                        matches!((&self.prior,&now),(Some((k,m,x)),Some((j,n,y))) if k==j && m==n && x!=y);
                }
                self.eligible = false;
            }
            self.prior = now;
            self.pending = None;
            self.observed = Some(key);
            self.unresolved = false;
            if self.unchanged {
                return Some(
                    "The comparable observation is unchanged. Reassess the intended result and use a different grounded strategy. Never retry an uncertain submission.",
                );
            }
            if id == "browser.act" && verb(a) == "inspect_interactive" {
                self.no_dom = status == Some("geometry");
            }
            self.visual = matches!(status, Some("visual" | "board" | "geometry"));
            if self.visual {
                return Some(
                    "Graphics present, not proof of play. Check whether activity is already underway: objects, positions, turn, objective, blocker. Do not hunt for an assumed start control. Use same-window describe_screen for geometry; compare before/after, not OCR alone.",
                );
            }
            if self.acted {
                return Some(
                    "Observed again. Compare the requested effect with the new evidence. Unrelated change is not success. Stop if ambiguous.",
                );
            }
        }
        None
    }
    pub(crate) fn scoped_read(&mut self) {
        self.vetoed = false;
    }
    pub(crate) fn blocked(&self) -> bool {
        self.vetoed
            || self.assistance
            || self.unresolved
            || self.pending.is_some()
            || self.unchanged
            || (self.strict && !self.progress)
    }
    pub(crate) fn retry(&mut self) -> bool {
        if self.blocked() && !self.assistance && !self.nudged {
            self.nudged = true;
            true
        } else {
            false
        }
    }
    pub(crate) fn stop(&self) -> &'static str {
        if self.assistance {
            "User assistance needed for authentication or a challenge. Task not confirmed."
        } else if self.strict && !self.progress {
            "No verified task progress. Opening, inspecting or clicking alone does not establish a move. Observe the current activity and verify an intended effect."
        } else {
            HOLD
        }
    }
    pub(crate) fn suppressed(&mut self) -> bool {
        self.vetoed = true;
        self.attempts = self.attempts.saturating_add(1);
        self.attempts >= 3
    }
}
/// One host-approved input. All before facts must hold in the latest
/// observation, and all after facts in a new one before moving forward.
#[derive(Clone, Debug)]
pub struct SurfaceStep {
    pub before: ToolArguments,
    pub arguments: ToolArguments,
    pub after: ToolArguments,
}

/// Run-local L2 host policy, never populated from a model or page. Empty
/// steps mean verify-only. The adapter must bind scope atomically on writes
/// and supply fresh trusted surface06_* presentation metadata on reads.
#[derive(Clone, Debug)]
pub struct SurfaceContract {
    pub scope: String,
    pub tool: String,
    pub read: ToolArguments,
    pub steps: Vec<SurfaceStep>,
    pub goal: ToolArguments,
}

/// Fixed vocabulary only: no expected selector, payload, predicate or scope is
/// copied into the correction. A rejected call is never a proposed replacement.
#[derive(Clone, Copy)]
pub(crate) enum Rejection {
    WrongSurface,
    WrongRead,
    Pending,
    Precondition,
    Proposal,
    AlreadyVerified,
    Uncertain,
    Feedback,
}
impl Rejection {
    pub(crate) fn hint(self) -> &'static str {
        match self {
            Self::WrongSurface => "surface07_wrong_surface: Stay on the authorized surface. Check the target identity.",
            Self::WrongRead => "surface07_wrong_read: Observation parameters do not match the authorized read.",
            Self::Pending => "surface07_pending: Check the previous effect; never resubmit it.",
            Self::Precondition => "surface07_precondition: Required state not established. Check current readiness and blockers.",
            Self::Proposal => "surface07_proposal_mismatch: Reassess the action, target and payload. Propose a different grounded input or stop.",
            Self::AlreadyVerified => "surface07_redundant: No further input allowed. Reinspect and stop.",
            Self::Uncertain => "surface07_uncertain: Stop. Never repeat an uncertain input.",
            Self::Feedback => "surface07_feedback: Resolve the observation blocker before continuing.",
        }
    }
}

#[derive(Default)]
pub(crate) struct Guard<'a> {
    contract: Option<&'a SurfaceContract>,
    index: usize,
    pending: bool,
    sequence: u64,
    ready: bool,
    verified: bool,
    uncertain: bool,
}
fn satisfies(now: &ToolArguments, predicate: &ToolArguments) -> bool {
    predicate
        .iter()
        .all(|(key, expected)| now.get(key) == Some(expected))
}
impl<'a> Guard<'a> {
    pub(crate) fn new(contract: Option<&'a SurfaceContract>) -> crate::HarnessResult<Self> {
        if let Some(c) = contract {
            let target = surface(&c.tool, &c.read);
            if c.scope.trim().is_empty()
                || c.goal.is_empty()
                || !observe(&c.tool, &c.read)
                || (c.tool == "computer.act"
                    && !matches!(c.read.get("window_id"), Some(Value::Integer(n)) if *n > 0))
                || c.steps.iter().any(|s| {
                    !input(&c.tool, &s.arguments)
                        || surface(&c.tool, &s.arguments) != target
                        || s.before.is_empty()
                        || s.after.is_empty()
                        || !s
                            .after
                            .iter()
                            .any(|(k, v)| s.before.get(k).is_some_and(|old| old != v))
                })
            {
                return Err(crate::Failure::invalid(
                    "surface.contract",
                    "Expected scoped observation, goal and input transitions with a required change",
                ));
            }
        }
        Ok(Self {
            contract,
            ..Self::default()
        })
    }
    pub(crate) fn veto(&self, id: &str, a: &ToolArguments) -> Option<Rejection> {
        let c = self.contract?;
        if id == c.tool && a == &c.read {
            return None;
        }
        Some(if self.uncertain {
            Rejection::Uncertain
        } else if self.verified {
            Rejection::AlreadyVerified
        } else if self.pending {
            Rejection::Pending
        } else if id != c.tool || surface(id, a) != surface(id, &c.read) {
            Rejection::WrongSurface
        } else if observe(id, a) {
            Rejection::WrongRead
        } else if !self.ready {
            Rejection::Precondition
        } else if c.steps.get(self.index).is_some_and(|s| &s.arguments == a) {
            return None;
        } else {
            Rejection::Proposal
        })
    }
    // Revoke old evidence even if authority denies the refresh, or repeat
    // suppression intervenes. Never reset an effect, sequence or step index.
    pub(crate) fn invalidate(&mut self) -> bool {
        self.ready = false;
        self.verified = false;
        !self.uncertain
    }
    pub(crate) fn reason(&self) -> &'static str {
        if self.uncertain {
            "Uncertain input. Stop; do not repeat."
        } else if self.ready {
            "Only the exact next authorized input is allowed. Check its target and arguments."
        } else if self.verified {
            "Goal already verified. Do not act again. Reinspect and stop."
        } else {
            "Scoped goal unverified. Inspect the authorized target and check required state. Do not repeat an input."
        }
    }
    pub(crate) fn blocked(&self) -> bool {
        self.contract.is_some() && !self.verified
    }
    // Called only on real dispatch results, never on synthesized transcripts.
    pub(crate) fn after(&mut self, a: &ToolArguments, meta: Option<&BTreeMap<String, String>>) {
        let Some(c) = self.contract else { return };
        self.ready = false;
        self.verified = false;
        let field = |k: &str| meta.and_then(|m| m.get(k)).map(String::as_str);
        let bound = field("surface06_scope") == Some(c.scope.as_str());
        if a != &c.read {
            // Consume the permit even if the tool fails: no retry on uncertain effects.
            self.pending = true;
            self.uncertain = !bound || field("surface05") != Some("input");
            return;
        }
        if self.uncertain
            || !bound
            || !matches!(
                field("surface05"),
                Some("read" | "board" | "visual" | "geometry")
            )
        {
            return;
        }
        let Some(seq) = field("surface06_seq")
            .and_then(|s| s.parse::<u64>().ok())
            .filter(|n| *n > self.sequence)
        else {
            return;
        };
        self.sequence = seq;
        let Some(Value::Object(now)) =
            field("surface06_facts").and_then(|s| Value::parse_json(s).ok())
        else {
            return;
        };
        if self.pending {
            if !satisfies(&now, &c.steps[self.index].after) {
                return;
            }
            self.pending = false;
            self.index += 1;
        }
        if let Some(step) = c.steps.get(self.index) {
            self.ready = satisfies(&now, &step.before) && !satisfies(&now, &c.goal);
        } else {
            self.verified = satisfies(&now, &c.goal)
                && c.steps.last().is_none_or(|s| satisfies(&now, &s.after));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn args(action: &str, w: i64) -> ToolArguments {
        BTreeMap::from([
            ("action".into(), Value::String(action.into())),
            ("window_id".into(), Value::Integer(w)),
        ])
    }
    fn m(kind: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("surface05".into(), kind.into())])
    }
    #[test]
    fn unrelated_window_or_ocr_cannot_clear_board_input() {
        let mut f = Feedback::default();
        let c = "computer.act";
        f.after(c, &args("describe_screen", 3), Some(&m("board")));
        f.after(c, &args("click", 3), Some(&m("input")));
        for (a, w) in [("describe_screen", 4), ("read_text", 3)] {
            f.after(c, &args(a, w), Some(&m("read")));
            assert!(f.blocked());
        }
        f.after(c, &args("describe_screen", 3), Some(&m("board")));
        assert!(!f.blocked());
    }
    #[test]
    fn failures_need_fresh_read_not_prose() {
        let mut f = Feedback::default();
        let b = "browser.act";
        f.after(b, &args("click", 0), None);
        assert!(f.veto(b, &args("click", 0)).is_some());
        assert!(f.retry());
        assert!(!f.retry());
        f.after(b, &args("inspect_interactive", 0), Some(&m("read")));
        assert!(!f.blocked());
    }
    #[test]
    fn active_visual_surface_rejects_invented_controls_and_allows_observed_alternative() {
        let mut f = Feedback::default();
        let b = "browser.act";
        let c = "computer.act";
        f.after(b, &args("inspect_interactive", 0), Some(&m("geometry")));
        let mut click = args("click", 0);
        click.insert("selector".into(), Value::String("Play Now".into()));
        assert!(f.veto(b, &click).is_some());
        assert!(f.veto(c, &args("click", 5)).is_some());
        f.after(c, &args("describe_screen", 5), Some(&m("board")));
        assert!(f.veto(c, &args("click", 5)).is_none());
    }
    #[test]
    fn isolated_snapshot_not_url_or_empty_output() {
        let mut f = Feedback::default();
        let i = "computer.isolated_browser";
        assert!(f.veto(i, &args("press", 1)).is_some());
        f.after(i, &args("snapshot", 1), Some(&m("read")));
        assert!(f.veto(i, &args("press", 1)).is_none());
        f.after(i, &args("press", 1), Some(&m("read")));
        for (v, k) in [("get_url", "read"), ("snapshot", "failed")] {
            f.after(i, &args(v, 1), Some(&m(k)));
            assert!(f.blocked());
        }
        f.after(i, &args("snapshot", 1), Some(&m("read")));
        assert!(!f.blocked());
    }
    #[test]
    fn launch_noop_and_wrong_target_never_count_as_progress() {
        let mut f = Feedback::new(true);
        let c = "computer.act";
        f.after(c, &args("open_system_app", 0), Some(&m("read")));
        assert!(f.blocked());
        let mut a = m("board");
        a.insert("surface_reading".into(), "frame:a".into());
        f.after(c, &args("describe_screen", 3), Some(&a));
        assert!(f.blocked());
        f.after(c, &args("click", 3), Some(&m("input")));
        f.after(c, &args("describe_screen", 3), Some(&a));
        assert!(f.blocked());
        f.after(c, &args("click", 3), Some(&m("input")));
        a.insert("surface_reading".into(), "frame:b".into());
        f.after(c, &args("describe_screen", 4), Some(&a));
        assert!(f.blocked());
        f.after(c, &args("describe_screen", 3), Some(&a));
        assert!(!f.blocked());
    }
    #[test]
    fn changing_read_projection_or_failing_after_success_never_proves_progress() {
        let mut f = Feedback::new(true);
        let b = "browser.act";
        let mut a=m("read");
        let read=args("inspect_interactive",0);
        let click=args("click",0);
        a.insert("surface_reading".into(), "initial".into());
        f.after(b,&read,Some(&a)); f.after(b,&click,Some(&m("input")));
        a.insert("surface_reading".into(), "different".into());
        f.after(b,&args("extract_page_text",0),Some(&a));
        assert!(f.blocked() && f.veto(b,&click).is_some());
        f.after(b,&read,Some(&a)); assert!(!f.blocked());
        f.after(b,&click,None);
        a.insert("surface_reading".into(), "other".into());
        f.after(b,&read,Some(&a)); assert!(f.blocked());
    }
    #[test]
    fn challenge_cannot_be_cleared_by_text() {
        let mut f = Feedback::default();
        let b = "browser.act";
        f.after(b, &args("inspect_interactive", 0), Some(&m("assist")));
        f.after(b, &args("extract_page_text", 0), Some(&m("read")));
        assert!(f.blocked() && !f.retry());
    }
}
