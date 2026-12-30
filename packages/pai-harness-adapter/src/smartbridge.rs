//! The live gateway binds only an existing verified local provider. The decision
//! functions below are for checkpoint qualification, not authorization tokens.
use crate::{strict_tool_arguments, PaiLlamaLocalProvider};
use inbharat_harness_core::{
    CancellationToken, Failure, HarnessResult, ModelChunk, ModelProvider, ModelRequest,
    ModelResponse,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};
pub const REGISTRY: &str = include_str!("06_PROVIDER_REGISTRY.json");
pub struct LocalGateway(pub PaiLlamaLocalProvider);
impl ModelProvider for LocalGateway {
    fn stream_hybrid_local(&self, request:&ModelRequest, cancel:&CancellationToken,
        sink:&mut dyn FnMut(ModelChunk)->HarnessResult<()>) -> HarnessResult<ModelResponse> {
        // Keep all normal gateway binding, cancellation and proposal checks.
        LocalGateway(self.0.isolated_hybrid_copy()).stream(request, cancel, sink)
    }
    fn publish_hybrid_local(&self, text:&str) { self.0.publish_hybrid_local(text); }
    fn id(&self) -> &str {
        self.0.id()
    }
    fn models(&self) -> Vec<String> {
        self.0.models()
    }
    fn stream(
        &self,
        r: &ModelRequest,
        c: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        self.stream_with_slot(r, c, None, sink)
    }
    fn stream_with_slot(&self, r: &ModelRequest, c: &CancellationToken, bytes: Option<u32>,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        c.check("smartbridge.start")?;
        if r.provider != self.id()
            || !self.models().contains(&r.model)
            || r.request_id.trim().is_empty()
        {
            return Err(Failure::invalid("smartbridge.binding", "unbound inference"));
        }
        let mut seen = BTreeSet::new();
        let result = self.0.stream_with_slot(r, c, bytes, &mut |event| {
            c.check("smartbridge.chunk")?;
            if let ModelChunk::ToolCall {
                call_id,
                tool_id,
                arguments,
                ..
            } = &event
            {
                if call_id.trim().is_empty()
                    || !seen.insert(call_id.clone())
                    || !r.tools.iter().any(|t| &t.id == tool_id)
                    || strict_tool_arguments(arguments).is_none()
                {
                    return Err(Failure::invalid("smartbridge.proposal", "invalid proposal"));
                }
            }
            sink(event)
        })?;
        c.check("smartbridge.finish")?;
        Ok(result)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Local,
    Cloud,
    Hybrid,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Managed,
    IsolatedOllama,
    Unknown,
    Cloud,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target<'a> {
    pub provider: &'a str,
    pub model: &'a str,
}
#[derive(Clone, Debug)]
pub struct Candidate<'a> {
    pub target: Target<'a>,
    pub place: Place,
    pub qualified: bool,
    pub ready: bool,
    pub tools: bool,
    pub vision: bool,
    pub context: u32,
    pub output: u32,
    pub quality_bp: u16,
    pub latency_ms: u32,
    pub max_cost_micro: Option<u64>,
}
/// Borrowed from the harness. Never serialize receipts or the whole checkpoint to a provider.
#[derive(Clone, Debug)]
pub struct Step<'a> {
    pub task: &'a str,
    pub turn: &'a str,
    pub attempt: &'a str,
    pub receipts: &'a [&'a str],
    pub remaining: &'a [&'a str],
    pub context_refs: &'a [&'a str],
    pub safe_boundary: bool,
    pub cancelled: bool,
    pub previous: Option<Target<'a>>,
    pub switches: u8,
    pub pin: Option<Target<'a>>,
    pub mode: Mode,
    pub approved_cloud: Option<Target<'a>>,
    pub egress_ok: bool,
    pub budget_micro: u64,
    pub input: u32,
    pub output: u32,
    pub tools: bool,
    pub vision: bool,
    pub quality_floor_bp: u16,
    pub remaining_ms: u32,
}
#[derive(Debug, PartialEq, Eq)]
pub enum Deny {
    Interrupted,
    NoRoute,
    OverBudget,
    Duplicate,
    Unavailable,
}
pub fn select<'a>(s: &Step<'a>, pool: &[Candidate<'a>]) -> Result<Target<'a>, Deny> {
    if s.cancelled
        || !s.safe_boundary
        || s.remaining_ms == 0
        || s.output == 0
        || [s.task, s.turn, s.attempt]
            .iter()
            .any(|x| x.trim().is_empty())
    {
        return Err(Deny::Interrupted);
    }
    let need = s.input.checked_add(s.output).ok_or(Deny::NoRoute)?;
    pool.iter()
        .filter(|p| {
            let t = p.target;
            if !p.ready
                || !p.qualified
                || t.model.is_empty()
                || t.provider.is_empty()
                || s.pin.is_some_and(|x| x != t)
                || p.context < need
                || p.output < s.output
                || s.tools && !p.tools
                || s.vision && !p.vision
                || p.quality_bp < s.quality_floor_bp
                || p.quality_bp > 10000
                || p.latency_ms > s.remaining_ms
                || s.switches >= 2 && s.previous != Some(t)
            {
                return false;
            }
            match p.place {
                Place::Unknown => false,
                Place::Managed => s.mode != Mode::Cloud && t.provider == "pai-llama-local",
                Place::IsolatedOllama => s.mode != Mode::Cloud && t.provider == "ollama-local",
                Place::Cloud => {
                    s.mode != Mode::Local
                        && matches!(t.provider, "openai" | "gemini")
                        && s.approved_cloud == Some(t)
                        && s.egress_ok
                        && p.max_cost_micro.is_some_and(|x| x <= s.budget_micro)
                }
            }
        })
        .min_by_key(|p| {
            (
                p.place == Place::Cloud,
                p.max_cost_micro.unwrap_or(0),
                p.latency_ms,
                std::cmp::Reverse(p.quality_bp),
                p.target.provider,
                p.target.model,
            )
        })
        .map(|p| p.target)
        .ok_or(Deny::NoRoute)
}
/// One instance per task, integer micro-units in one currency. A missing settlement
/// (including an ambiguous timeout) keeps the entire hold. Not durable across restart.
pub struct Holds {
    limit: u64,
    state: Mutex<BTreeMap<String, (u64, bool)>>,
}
impl Holds {
    pub fn new(limit: u64) -> Self {
        Self {
            limit,
            state: Mutex::new(BTreeMap::new()),
        }
    }
    pub fn reserve(&self, id: &str, max: Option<u64>) -> Result<(), Deny> {
        let cost = max.ok_or(Deny::OverBudget)?;
        let mut m = self.state.lock().map_err(|_| Deny::Unavailable)?;
        if id.is_empty() || m.contains_key(id) {
            return Err(Deny::Duplicate);
        }
        if m.values()
            .try_fold(cost, |v, x| v.checked_add(x.0))
            .is_none_or(|n| n > self.limit)
        {
            return Err(Deny::OverBudget);
        }
        m.insert(id.into(), (cost, false));
        Ok(())
    }
    pub fn settle(&self, id: &str, actual: u64) -> Result<(), Deny> {
        let mut m = self.state.lock().map_err(|_| Deny::Unavailable)?;
        let x = m.get_mut(id).ok_or(Deny::Unavailable)?;
        if x.1 {
            return Err(Deny::Duplicate);
        }
        let excess = actual > x.0;
        *x = (actual, true);
        if excess {
            Err(Deny::OverBudget)
        } else {
            Ok(())
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frozen() {
        let j: serde_json::Value = serde_json::from_str(REGISTRY).unwrap();
        let a = j["profiles"].as_array().unwrap();
        assert_eq!(a.len(), 10);
        assert_eq!(
            a.iter()
                .map(|p| p["id"].as_str().unwrap())
                .collect::<BTreeSet<_>>()
                .len(),
            10
        );
        assert!(a.iter().all(|p| p["enabled"] == false
            && p["verification"] == "unverified"
            && p["credential_ref"].is_null()));
    }
    #[test]
    fn concurrent() {
        let b = Holds::new(10);
        std::thread::scope(|scope| {
            let v: Vec<_> = (0..16)
                .map(|i| {
                    let b = &b;
                    scope.spawn(move || b.reserve(&i.to_string(), Some(6)))
                })
                .collect();
            assert_eq!(
                v.into_iter()
                    .map(|h| h.join().unwrap())
                    .filter(Result::is_ok)
                    .count(),
                1
            );
        });
        assert_eq!(b.reserve("x", None), Err(Deny::OverBudget));
        assert_eq!(b.reserve("z", Some(u64::MAX)), Err(Deny::OverBudget));
    }
    #[test]
    fn reconciliation() {
        let b = Holds::new(10);
        b.reserve("a", Some(10)).unwrap();
        assert!(b.reserve("b", Some(1)).is_err());
        b.settle("a", 4).unwrap();
        assert!(b.settle("a", 0).is_err());
        assert!(b.reserve("a", Some(1)).is_err());
        b.reserve("b", Some(6)).unwrap();
        assert!(b.settle("b", 9).is_err());
        assert!(b.reserve("c", Some(1)).is_err());
    }
    #[test]
    fn checkpoint_policy_only() {
        let l = Target {
            provider: "pai-llama-local",
            model: "a",
        };
        let c = Target {
            provider: "gemini",
            model: "b",
        };
        let mut s = Step {
            task: "t",
            turn: "1",
            attempt: "1",
            receipts: &["paid"],
            remaining: &["summarize"],
            context_refs: &[],
            safe_boundary: true,
            cancelled: false,
            previous: None,
            switches: 0,
            pin: None,
            mode: Mode::Hybrid,
            approved_cloud: Some(c),
            egress_ok: true,
            budget_micro: 7,
            input: 8,
            output: 4,
            tools: false,
            vision: false,
            quality_floor_bp: 9000,
            remaining_ms: 500,
        };
        let local = Candidate {
            target: l,
            place: Place::Managed,
            qualified: true,
            ready: true,
            tools: false,
            vision: false,
            context: 12,
            output: 4,
            quality_bp: 9100,
            latency_ms: 100,
            max_cost_micro: Some(0),
        };
        let mut pool = [
            Candidate {
                target: c,
                place: Place::Cloud,
                context: 100,
                max_cost_micro: Some(7),
                ..local.clone()
            },
            local,
        ];
        assert_eq!(select(&s, &pool), Ok(l));
        s.previous = Some(l);
        s.input = 9;
        s.attempt = "2";
        assert_eq!(select(&s, &pool), Ok(c));
        s.safe_boundary = false;
        assert_eq!(select(&s, &pool), Err(Deny::Interrupted));
        s.safe_boundary = true;
        s.egress_ok = false;
        assert!(select(&s, &pool).is_err());
        s.egress_ok = true;
        s.mode = Mode::Local;
        assert!(select(&s, &pool).is_err());
        s.mode = Mode::Hybrid;
        s.previous = Some(c);
        s.switches = 1;
        s.input = 8;
        s.attempt = "3";
        assert_eq!(select(&s, &pool), Ok(l));
        assert_eq!(s.receipts, &["paid"]);
        s.mode = Mode::Cloud;
        pool[0].max_cost_micro = None;
        assert!(select(&s, &pool).is_err());
        s.mode = Mode::Local;
        pool[1].place = Place::Unknown;
        assert!(select(&s, &pool).is_err());
        s.cancelled = true;
        assert_eq!(select(&s, &pool), Err(Deny::Interrupted));
    }
}
/// Prospective bridge imports only. Not evidence that legacy vault rows have lineage.
#[derive(Clone, Copy, Debug)]
pub enum Origin {
    UserAuthored,
    Licensed,
    LocalGenerated,
    Cloud,
    CloudDerivative,
    Unknown,
}
pub fn allow_training(
    lineage: &[Origin],
    rights: bool,
    consent: bool,
    base_compatible: bool,
    secret_free: bool,
) -> bool {
    rights
        && consent
        && base_compatible
        && secret_free
        && !lineage.is_empty()
        && lineage
            .iter()
            .all(|x| matches!(x, Origin::UserAuthored | Origin::Licensed))
}
#[test]
fn restrictive_lineage() {
    use Origin::*;
    for bad in [Cloud, CloudDerivative, Unknown, LocalGenerated] {
        assert!(!allow_training(
            &[UserAuthored, bad],
            true,
            true,
            true,
            true
        ));
    }
    assert!(!allow_training(&[], true, true, true, true));
    assert!(!allow_training(&[Licensed], true, false, true, true));
    assert!(allow_training(
        &[Licensed, UserAuthored],
        true,
        true,
        true,
        true
    ));
}
