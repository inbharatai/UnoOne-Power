//! Structured in-process model/tool exchange. This does not grant actions or
//! egress. Verified results are host-private; send only approved projections.
use crate::{
    error::{Failure, HarnessResult},
    providers::{FinishReason, ModelResponse},
    session::{Event, EventData},
    value::Value,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Eq, PartialEq)]
pub struct WireCallIdentity {
    pub call_id: String,
    pub item_id: Option<String>,
    /// Provider-native data; never print or replay across provider/model/run bindings.
    pub signature: Option<String>,
}
impl std::fmt::Debug for WireCallIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireCallIdentity")
            .field("call_id", &self.call_id)
            .field("has_item_id", &self.item_id.is_some())
            .field("has_signature", &self.signature.is_some())
            .finish()
    }
}
pub struct StructuredReply {
    pub response: ModelResponse,
    /// One identity per native ToolCall chunk, in exactly the same order.
    pub identities: Vec<WireCallIdentity>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HostToolStatus {
    NotDispatched,
    Denied,
    Failed,
    Unconfirmed,
    Verified {
        result_chain: String,
        verification_chain: String,
    },
}
#[derive(Clone, Eq, PartialEq)]
pub struct ToolExchangeCall {
    pub identity: WireCallIdentity,
    pub tool_id: String,
    pub exact_arguments_json: String,
    pub outcome: HostToolStatus,
    receipt: Option<Box<VerifiedReceipt>>,
}
// No Debug: the body and its binding are local host data. Keep the original
// binding because callers can clone a call and edit its public fields.
#[derive(Clone, Eq, PartialEq)]
struct VerifiedReceipt {
    identity: WireCallIdentity,
    tool_id: String,
    arguments: String,
    outcome: HostToolStatus,
    output: String,
}
impl ToolExchangeCall {
    /// Canonical JSON of the verified session result, for local host policy
    /// evaluation only. This is not a grant to disclose it to a model.
    #[must_use]
    pub fn verified_output(&self) -> Option<&str> {
        let receipt = self.receipt.as_ref()?;
        (receipt.identity == self.identity
            && receipt.tool_id == self.tool_id
            && receipt.arguments == self.exact_arguments_json
            && receipt.outcome == self.outcome)
            .then_some(receipt.output.as_str())
    }
}
impl std::fmt::Debug for ToolExchangeCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolExchangeCall")
            .field("identity", &self.identity)
            .field("tool_id", &self.tool_id)
            .field("argument_bytes", &self.exact_arguments_json.len())
            .field("outcome", &self.outcome)
            .finish()
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolExchangeBatch {
    pub request_id: String,
    pub calls: Vec<ToolExchangeCall>,
}
/// Fixed harness-authored guidance, never provider text or a local tool result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StructuredDirective {
    RequireInitialTool,
    RequirePresentationHtml,
    CorrectProse,
    AttemptWeb,
    AvoidRepeatedTool,
    IncompleteToolOutcome,
    ResultsWithheld,
}
impl StructuredDirective {
    pub fn instruction(self) -> &'static str {
        match self {
            Self::RequireInitialTool => "The previous reply did not call a tool. Make a registered tool call for the user's request, or report that it cannot be done.",
            Self::RequirePresentationHtml => "For this presentation request, create a designed HTML slide deck with fs.write (not a Markdown outline) or hand the request to Cloud.",
            Self::CorrectProse => "The previous reply contained code instead of a tool call. Use a registered tool if appropriate, or report that the task cannot be done.",
            Self::AttemptWeb => "Consider whether an available registered tool can obtain the requested current information; otherwise report the limitation.",
            Self::AvoidRepeatedTool => "A repeated tool call was suppressed. Do not repeat it; report limitations or choose a different permitted action.",
            Self::IncompleteToolOutcome => "A tool call was denied, failed, or not dispatched. Do not claim its requested effect succeeded; recover only when safe or report the limitation.",
            Self::ResultsWithheld => "Local tool result contents are not in this history. Use only separately approved projections; do not invent missing contents.",
        }
    }
}

/// Created afresh for each real `run_in_session` call. No cross-run replay.
/// Host-private. Only approved projections may enter provider wire history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StructuredToolHistory {
    session: String,
    turn: u32,
    batches: Vec<ToolExchangeBatch>,
    directives: Vec<StructuredDirective>,
    require_tool: bool,
}
impl StructuredToolHistory {
    pub fn session_id(&self) -> &str {
        &self.session
    }
    pub fn turn(&self) -> u32 {
        self.turn
    }
    pub fn batches(&self) -> &[ToolExchangeBatch] {
        &self.batches
    }
    /// Only bounded, harness-authored instructions for the next request.
    pub fn directives(&self) -> &[StructuredDirective] { &self.directives }
    pub fn requires_tool(&self) -> bool { self.require_tool }
    pub(crate) fn require_tool(&mut self) { self.require_tool = true; }
    pub(crate) fn instruct(&mut self, directive: StructuredDirective) {
        if !self.directives.contains(&directive) { self.directives.push(directive); }
    }
    pub(crate) fn clear_directives(&mut self) { self.directives.clear(); }
    pub(crate) fn new(session: String, turn: u32) -> Self {
        Self {
            session,
            turn,
            batches: Vec::new(),
            directives: Vec::new(),
            require_tool: false,
        }
    }
    pub(crate) fn admit(
        &self,
        request_id: String,
        response: &ModelResponse,
        streamed: &[(String, String, String)],
        ids: Vec<WireCallIdentity>,
        allowed: &[String],
    ) -> HarnessResult<Option<ToolExchangeBatch>> {
        let deny = || {
            Failure::invalid(
                "model.structured",
                "Malformed, unregistered, duplicate or incomplete native tool batch",
            )
        };
        if response.finish != FinishReason::ToolCalls {
            return if streamed.is_empty() && ids.is_empty() {
                Ok(None)
            } else {
                Err(deny())
            };
        }
        const MAX_BATCHES: usize = 64;
        if self.batches.len() >= MAX_BATCHES {
            return Err(Failure::invalid(
                "model.structured",
                "Tool-call batch limit reached for this turn; stop and summarize progress.",
            ));
        }
        if streamed.is_empty()
            || streamed.len() > 16
            || streamed.len() != ids.len()
            || self.batches.iter().any(|b| b.request_id == request_id)
        {
            return Err(deny());
        }
        let mut seen = BTreeSet::new();
        let mut item_ids = BTreeSet::new();
        let mut bytes = 0usize;
        let mut calls = Vec::new();
        for ((id, tool, args), wire) in streamed.iter().zip(ids) {
            if id != &wire.call_id
                || id.is_empty()
                || id.len() > 128
                || id.chars().any(char::is_control)
                || !seen.insert(id)
                || self
                    .batches
                    .iter()
                    .flat_map(|b| &b.calls)
                    .any(|c| c.identity.call_id == *id)
                || wire
                    .item_id
                    .as_ref()
                    .is_some_and(|item| !item_ids.insert(item.clone()))
                || !allowed.contains(tool)
                || args.len() > 64 * 1024
                || !matches!(Value::parse_json(args), Ok(Value::Object(_)))
                || wire.item_id.as_ref().is_some_and(|i| {
                    i.is_empty() || i.len() > 256 || i.chars().any(char::is_control)
                })
                || wire.signature.as_ref().is_some_and(|sig| {
                    sig.is_empty() || sig.len() > 8192 || sig.chars().any(char::is_control)
                })
            {
                return Err(deny());
            }
            bytes = bytes
                .saturating_add(args.len())
                .saturating_add(wire.signature.as_ref().map_or(0, String::len));
            if bytes > 128 * 1024 {
                return Err(deny());
            }
            calls.push(ToolExchangeCall {
                identity: wire,
                tool_id: tool.clone(),
                exact_arguments_json: args.clone(),
                outcome: HostToolStatus::NotDispatched,
                receipt: None,
            });
        }
        Ok(Some(ToolExchangeBatch { request_id, calls }))
    }
    pub(crate) fn record(
        &mut self,
        mut batch: ToolExchangeBatch,
        events: &[Event],
        mut successes: BTreeMap<String, Value>,
    ) -> HarnessResult<()> {
        let ambiguous = || Failure::invalid(
            "model.structured",
            "Tool receipts do not match dispatch; reconcile before continuing",
        );
        // Dispatch is sequential. Consume the entire current request's receipt
        // stream, not a first/last match that could hide duplicates or swaps.
        if events.iter().any(|e| e.session_id.as_str() != self.session) {
            return Err(ambiguous());
        }
        let mut receipts = events.iter().filter(|e| matches!(e.data,
            EventData::ToolCall { .. } | EventData::ToolResult { .. } | EventData::Verification { .. }
        ));
        for call in &mut batch.calls {
            let id = &call.identity.call_id;
            let start = receipts.next().ok_or_else(ambiguous)?;
            let result = receipts.next().ok_or_else(ambiguous)?;
            let verification = receipts.next().ok_or_else(ambiguous)?;
            let original = Value::parse_json(&call.exact_arguments_json).map_err(|_| ambiguous())?;
            if !matches!(&start.data, EventData::ToolCall { call_id, tool_id, arguments }
                if call_id == id && tool_id == &call.tool_id && arguments == &original)
                || start.seq >= result.seq || result.seq >= verification.seq
                || verification.previous_chain != result.chain
            {
                return Err(ambiguous());
            }
            let EventData::ToolResult { call_id, tool_id, output, synthesized } = &result.data else {
                return Err(ambiguous());
            };
            let EventData::Verification { call_id: verified_id, passed, detail } = &verification.data else {
                return Err(ambiguous());
            };
            if call_id != id || verified_id != id || tool_id != &call.tool_id {
                return Err(ambiguous());
            }
            if *passed {
                if *synthesized || successes.remove(id).as_ref() != Some(output) {
                    return Err(ambiguous());
                }
                call.outcome = HostToolStatus::Verified {
                    result_chain: result.chain.clone(),
                    verification_chain: verification.chain.clone(),
                };
                call.receipt = Some(Box::new(VerifiedReceipt {
                    identity: call.identity.clone(),
                    tool_id: call.tool_id.clone(),
                    arguments: call.exact_arguments_json.clone(),
                    outcome: call.outcome.clone(),
                    output: output.to_canonical_json(),
                }));
            } else {
                call.outcome = match detail.as_str() {
                    "structured_effect_unconfirmed" => HostToolStatus::Unconfirmed,
                    "degenerate_repeat_suppressed" => HostToolStatus::NotDispatched,
                    "permission_denied" | "confirmation_denied" => HostToolStatus::Denied,
                    _ if *synthesized => HostToolStatus::NotDispatched,
                    _ => HostToolStatus::Failed,
                };
            }
        }
        if receipts.next().is_some() || !successes.is_empty() {
            return Err(ambiguous());
        }
        self.batches.push(batch);
        Ok(())
    }
}
