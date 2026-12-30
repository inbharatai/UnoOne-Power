//! A fresh instance per bound G12S run. The host authorizes the run locally;
//! actual egress approval belongs inside the structured cloud provider.
use super::*;
use crate::tool_exchange::{StructuredReply, StructuredToolHistory, WireCallIdentity};
use std::sync::atomic::{AtomicBool, Ordering};

/// One-way Local -> Cloud stage, never a second harness run. Both legs
/// share G12S admission, history, effect suppression, sink and deadline.
pub struct HybridStage {
    local: Arc<dyn ModelProvider>,
    local_model: String,
    cloud: Arc<dyn ModelProvider>,
    cloud_model: String,
    run: Mutex<Option<Run>>,
    handed_off: AtomicBool,
    defer_publication: AtomicBool,
    pending_publication: Mutex<Option<String>>,
}
struct Run {
    session: String,
    turn: u32,
    requests: BTreeSet<String>,
    failed: bool,
}

impl HybridStage {
    pub const ID: &'static str = "pai-hybrid";

    /// Supply a trusted local adapter and an independently gated structured
    /// provider. Registration performs no inference or egress authorization.
    pub fn new(
        local: Arc<dyn ModelProvider>,
        local_model: &str,
        cloud: Arc<dyn ModelProvider>,
        cloud_model: &str,
    ) -> HarnessResult<Self> {
        if local.structured_tool_exchange()
            || !cloud.structured_tool_exchange()
            || cloud.hybrid_stage().is_some()
            || local.id() == cloud.id()
            || [local.id(), cloud.id()]
                .iter()
                .any(|id| !valid_identifier(id) || *id == Self::ID)
            || !valid_model_id(local_model)
            || !valid_model_id(cloud_model)
            || !local.models().iter().any(|m| m == local_model)
            || !cloud.models().iter().any(|m| m == cloud_model)
        {
            return Err(Failure::invalid(
                "model.hybrid",
                "Invalid local or structured cloud binding",
            ));
        }
        Ok(Self {
            local,
            local_model: local_model.into(),
            cloud,
            cloud_model: cloud_model.into(),
            run: Mutex::new(None),
            handed_off: AtomicBool::new(false),
            defer_publication: AtomicBool::new(false),
            pending_publication: Mutex::new(None),
        })
    }

    /// SB23 defers the auxiliary Local token callback until the native host
    /// has persisted the returned outcome and rechecked the originating Chat.
    /// Ordinary Hybrid users retain the historical immediate publication.
    pub fn defer_local_publication(&self) {
        self.defer_publication.store(true, Ordering::Release);
    }

    pub fn publish_deferred_local(&self) -> HarnessResult<()> {
        let text = self
            .pending_publication
            .lock()
            .map_err(|_| Failure::invalid("model.hybrid", "Local publication state unavailable"))?
            .take();
        if let Some(text) = text {
            self.local.publish_hybrid_local(&text);
        }
        Ok(())
    }

    /// Includes attempted handoffs that were refused by the gateway.
    pub fn handed_off(&self) -> bool {
        self.handed_off.load(Ordering::Acquire)
    }

    pub(super) fn dispatch(
        &self,
        full: &ModelRequest,
        mut current: ModelRequest,
        history: &StructuredToolHistory,
        cancel: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<StructuredReply> {
        let denied = || Failure::invalid("model.hybrid", "Expected a fresh bound hybrid request");
        if full.provider != Self::ID
            || full.model != self.cloud_model
            || !full.attachments.is_empty()
        {
            return Err(denied());
        }
        let mut guard = self.run.try_lock().map_err(|_| denied())?;
        let run = guard.get_or_insert_with(|| Run {
            session: history.session_id().into(),
            turn: history.turn(),
            requests: BTreeSet::new(),
            failed: false,
        });
        if run.failed
            || run.session != history.session_id()
            || run.turn != history.turn()
            || !run.requests.insert(full.request_id.clone())
        {
            return Err(denied());
        }
        // Leave the run closed on any failure, including sink/cancellation.
        run.failed = true;
        if !self.handed_off() {
            let mut request = full.clone();
            // The Local leg receives only the registry reviewed for this
            // stage, not a broader desktop tool set rejected later by Cloud.
            request.tools = self.cloud.structured_tool_filter(full.tools.clone())?;
            request.provider = self.local.id().into();
            request.model.clone_from(&self.local_model);
            let mut identities = Vec::new();
            let mut sink_error: Option<Failure> = None;
            // Speculation ends before either sink is allowed to publish. Bound
            // withheld chunks just as the real runtime would bound its sink.
            let mut held = Vec::new();
            let mut bytes = 0usize;
            let mut streamed = String::new();
            let local = self
                .local
                .stream_hybrid_local(&request, cancel, &mut |chunk| {
                    if let Some(error) = &sink_error {
                        return Err(error.clone());
                    }
                    if let ModelChunk::ToolCall { call_id, .. } = &chunk {
                        identities.push(WireCallIdentity {
                            call_id: call_id.clone(),
                            item_id: None,
                            signature: None,
                        });
                    }
                    let result = (|| {
                        cancel.check("model.hybrid.buffer")?;
                        let n = match &chunk {
                            ModelChunk::TextDelta { text, .. }
                            | ModelChunk::ReasoningDelta { text, .. } => text.len(),
                            ModelChunk::ToolCall {
                                call_id,
                                tool_id,
                                arguments,
                                ..
                            } => call_id
                                .len()
                                .saturating_add(tool_id.len())
                                .saturating_add(arguments.len()),
                            _ => 0,
                        };
                        bytes = bytes.saturating_add(n);
                        if held.len() >= 16_384
                            || bytes > request.max_output_bytes.min(8 * 1024 * 1024)
                        {
                            return Err(Failure::invalid(
                                "model.hybrid.buffer",
                                "Local stream bound exceeded",
                            ));
                        }
                        if let ModelChunk::TextDelta { text, .. } = &chunk {
                            streamed.push_str(text);
                        }
                        held.push(chunk);
                        Ok(())
                    })();
                    sink_error = result.as_ref().err().cloned();
                    result
                });
            cancel.check("model.hybrid.local")?;
            if let Some(error) = sink_error {
                return Err(error);
            }
            let require_tool = history.batches().is_empty()
                && (history.requires_tool()
                    || history.directives().iter().any(|d| {
                        matches!(d, crate::tool_exchange::StructuredDirective::RequireInitialTool)
                    }));
            let require_presentation_html = history.directives().iter().any(|d| {
                matches!(d, crate::tool_exchange::StructuredDirective::RequirePresentationHtml)
            });
            let local_presentation_ok = !require_presentation_html
                || held.iter().any(|chunk| {
                    matches!(
                        chunk,
                        ModelChunk::ToolCall { tool_id, arguments, .. }
                            if tool_id == "fs.write"
                                && (arguments.contains(".html")
                                    || arguments.contains("<!DOCTYPE html")
                                    || arguments.contains("<!doctype html"))
                    )
                });
            match local {
                Ok(response) => {
                    if !matches!(
                        response.finish,
                        FinishReason::Stop | FinishReason::ToolCalls
                    ) || (response.finish == FinishReason::Stop) != identities.is_empty()
                        || held.iter().any(
                            |c| matches!(c, ModelChunk::Finish{reason} if *reason!=response.finish),
                        )
                        || (!streamed.is_empty() && streamed != response.text)
                    {
                        return Err(denied());
                    }
                    // A local prose refusal on a tool-required turn is not a
                    // completed task. Hand the same request to Cloud instead
                    // of publishing "I cannot do that" as the final answer.
                    if !(response.finish == FinishReason::Stop && require_tool)
                        && local_presentation_ok
                    {
                        for chunk in held {
                            cancel.check("model.hybrid.flush")?;
                            sink(chunk)?;
                        }
                        cancel.check("model.hybrid.publish")?;
                        if response.finish == FinishReason::Stop && !streamed.is_empty() {
                            if self.defer_publication.load(Ordering::Acquire) {
                                *self.pending_publication.lock().map_err(|_| denied())? =
                                    Some(streamed.clone());
                            } else {
                                self.local.publish_hybrid_local(&streamed);
                            }
                        }
                        cancel.check("model.hybrid.published")?;
                        run.failed = false;
                        return Ok(StructuredReply {
                            response,
                            identities,
                        });
                    }
                }
                Err(e) if identities.is_empty() && handoffable_local_failure(&e) => {}
                Err(e) => return Err(e),
            }
            self.handed_off.store(true, Ordering::Release);
        }
        // Only the already projected request may leave the local leg. The
        // gateway must independently approve any projection of typed history.
        current.provider = self.cloud.id().into();
        cancel.check("model.hybrid.cloud")?;
        let reply = self
            .cloud
            .stream_structured(&current, history, cancel, sink)?;
        cancel.check("model.hybrid.reply")?;
        run.failed = false;
        Ok(reply)
    }
}
fn handoffable_local_failure(e: &Failure) -> bool {
    if exact_length(e) {
        return true;
    }
    e.code == ErrorCode::BudgetExceeded
        && e.class == FailureClass::Resource
        && e.operation == "pai.model.decode"
        && e.details
            .get("local_finish")
            .map(String::as_str)
            .is_some_and(|reason| {
                matches!(
                    reason,
                    "malformed_tool_call"
                        | "empty_output"
                        | "context_exceeded"
                        | "not_tool_capable"
                )
            })
}

fn exact_length(e: &Failure) -> bool {
    e.code == ErrorCode::BudgetExceeded
        && e.class == FailureClass::Resource
        && e.operation == "pai.model.decode"
        && !e.retryable
        && e.attempt == 1
        && e.retry_after_ms.is_none()
        && e.details.len() == 1
        && e.details.get("local_finish").map(String::as_str) == Some("length_no_call")
}
impl ModelProvider for HybridStage {
    fn id(&self) -> &str {
        Self::ID
    }
    fn models(&self) -> Vec<String> {
        vec![self.cloud_model.clone()]
    }
    fn hybrid_stage(&self) -> Option<&HybridStage> {
        Some(self)
    }
    fn structured_tool_exchange(&self) -> bool {
        true
    }
    fn stream(
        &self,
        _: &ModelRequest,
        _: &CancellationToken,
        _: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        Err(Failure::invalid(
            "model.hybrid",
            "Hybrid requires a bound structured run",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn require_tool_persists_across_directive_clear() {
        let mut history = crate::tool_exchange::StructuredToolHistory::new("s".into(), 1);
        assert!(!history.requires_tool());
        history.require_tool();
        history.instruct(crate::tool_exchange::StructuredDirective::RequireInitialTool);
        history.clear_directives();
        assert!(history.requires_tool());
        assert!(history.directives().is_empty());
    }
    use crate::{
        runtime::{StructuredRunAuthorizer, StructuredRunScope},
        tool_exchange::HostToolStatus,
        tools::{
            ConfirmationMode, ReadFileTool, SideEffect, Tool, ToolArguments, ToolContext,
            ToolManifest, ToolOutput,
        },
        HarnessBuilder, RunOptions, RunOutcome, Session,
    };
    use std::sync::atomic::AtomicUsize;

    struct Allow;
    impl StructuredRunAuthorizer for Allow {
        fn authorize(&self, _: &StructuredRunScope<'_>) -> HarnessResult<()> {
            Ok(())
        }
    }
    impl PermissionProvider for Allow {
        fn authorize(&self, _: &str, _: Capability, _: &str) -> HarnessResult<PermissionDecision> {
            Ok(PermissionDecision::Allow)
        }
    }
    struct Effect(ToolManifest, Arc<AtomicUsize>);
    impl Tool for Effect {
        fn manifest(&self) -> &ToolManifest {
            &self.0
        }
        fn validate_arguments(&self, _: &ToolArguments) -> HarnessResult<()> {
            Ok(())
        }
        fn execute(&self, _: &ToolArguments, _: &ToolContext<'_>) -> HarnessResult<ToolOutput> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Ok(ToolOutput {
                value: Value::String("host-result".into()),
                model_content: "private-result".into(),
                presentation: BTreeMap::new(),
            })
        }
    }
    fn length() -> Failure {
        Failure::new(
            ErrorCode::BudgetExceeded,
            FailureClass::Resource,
            "pai.model.decode",
            "length",
        )
        .with_detail("local_finish", "length_no_call")
    }
    fn response(finish: FinishReason, text: &str) -> ModelResponse {
        ModelResponse {
            finish,
            text: text.into(),
            provider_request_id: None,
            input_units: None,
            output_units: None,
        }
    }
    fn proposal(id: &str) -> ModelChunk {
        ModelChunk::ToolCall {
            block: 0,
            call_id: id.into(),
            tool_id: "test.write".into(),
            arguments: "{}".into(),
        }
    }
    struct Probe {
        cloud: bool,
        case: &'static str,
        count: AtomicUsize,
    }
    impl ModelProvider for Probe {
        fn stream_hybrid_local(
            &self,
            r: &ModelRequest,
            c: &CancellationToken,
            sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
        ) -> HarnessResult<ModelResponse> {
            self.stream(r, c, sink) // Test fixture: no auxiliary emitter.
        }
        fn id(&self) -> &str {
            if self.cloud {
                "cloud"
            } else {
                "local"
            }
        }
        fn models(&self) -> Vec<String> {
            vec![self.id().into()]
        }
        fn structured_tool_exchange(&self) -> bool {
            self.cloud
        }
        fn stream(
            &self,
            r: &ModelRequest,
            cancel: &CancellationToken,
            sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
        ) -> HarnessResult<ModelResponse> {
            assert!(!self.cloud);
            assert_eq!((&*r.provider, &*r.model), ("local", "local"));
            assert!(r
                .messages
                .iter()
                .any(|m| m.content.contains("local-context")));
            let n = self.count.fetch_add(1, Ordering::SeqCst);
            match self.case {
                "effect" if n == 0 => {
                    sink(proposal("local-1"))?;
                    Ok(response(FinishReason::ToolCalls, ""))
                }
                "effect" => {
                    assert!(
                        r.messages
                            .iter()
                            .any(|m| m.role == ModelRole::Tool
                                && m.content.contains("private-result"))
                    );
                    Err(length())
                }
                "overflow" => {
                    for _ in 0..=16_384 {
                        sink(ModelChunk::Start { block: 0 })?;
                    }
                    Err(length())
                }
                "bad-finish" => {
                    sink(ModelChunk::Finish {
                        reason: FinishReason::Length,
                    })?;
                    Ok(response(FinishReason::Stop, "inconsistent"))
                }
                "tool-error" => {
                    sink(proposal("partial"))?;
                    Err(length())
                }
                "cancel" => {
                    cancel.cancel(crate::CancelCause::User);
                    Err(length())
                }
                "wrong-op" => {
                    let mut e = length();
                    e.operation = "pai.model.output".into();
                    Err(e)
                }
                "wrong-tag" => Err(length().with_detail("local_finish", "length")),
                "retryable" => {
                    let mut e = length();
                    e.retryable = true;
                    Err(e)
                }
                "prose" => {
                    let text = "local_finish=length_no_call";
                    sink(ModelChunk::TextDelta {
                        block: 0,
                        text: text.into(),
                    })?;
                    Ok(response(FinishReason::Stop, text))
                }
                "length-finish" => Ok(response(FinishReason::Length, "text")),
                "cloud-error" => Err(length()),
                _ => unreachable!(),
            }
        }
        fn stream_structured(
            &self,
            r: &ModelRequest,
            h: &StructuredToolHistory,
            _: &CancellationToken,
            sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
        ) -> HarnessResult<StructuredReply> {
            assert!(self.cloud);
            assert_eq!((&*r.provider, &*r.model), ("cloud", "cloud"));
            assert!(r.system.is_empty());
            assert_eq!(r.messages[0].content, "perform a task");
            assert_eq!(r.messages.len(), 1 + h.directives().len());
            let n = self.count.fetch_add(1, Ordering::SeqCst);
            if self.case == "cloud-error" {
                return Err(Failure::invalid("gateway.refused", "denied"));
            }
            assert_eq!(self.case, "effect");
            assert_eq!(h.batches()[0].calls[0].identity.call_id, "local-1");
            assert!(matches!(
                h.batches()[0].calls[0].outcome,
                HostToolStatus::Verified { .. }
            ));
            if n == 0 {
                sink(proposal("cloud-1"))?;
                Ok(StructuredReply {
                    response: response(FinishReason::ToolCalls, ""),
                    identities: vec![WireCallIdentity {
                        call_id: "cloud-1".into(),
                        item_id: None,
                        signature: None,
                    }],
                })
            } else {
                assert_eq!(
                    h.batches()[1].calls[0].outcome,
                    HostToolStatus::NotDispatched
                );
                Ok(StructuredReply {
                    response: response(FinishReason::Stop, "finished"),
                    identities: vec![],
                })
            }
        }
    }
    fn run(case: &'static str, counts: (usize, usize, usize)) -> HarnessResult<RunOutcome> {
        let probe = |cloud| {
            Arc::new(Probe {
                cloud,
                case,
                count: AtomicUsize::new(0),
            })
        };
        let local = probe(false);
        let cloud = probe(true);
        let effects = Arc::new(AtomicUsize::new(0));
        let stage = Arc::new(HybridStage::new(
            local.clone(),
            "local",
            cloud.clone(),
            "cloud",
        )?);
        let mut manifest = ReadFileTool::default().manifest().clone();
        manifest.id = "test.write".into();
        manifest.side_effect = SideEffect::Write;
        manifest.confirmation = ConfirmationMode::OnSideEffect;
        let harness = HarnessBuilder::local_embedded(std::env::temp_dir())?
            .permission_provider(Arc::new(Allow))
            .confirmation_provider(Arc::new(StaticConfirmationProvider {
                outcome: ConfirmationOutcome::AllowedOnce,
            }))
            .register_model(stage.clone())?
            .register_tool(Arc::new(Effect(manifest, effects.clone())))?
            .build();
        let mut session = Session::in_memory()?;
        let options = RunOptions {
            explicit_level: Some(ExecutionLevel::L2),
            provider: HybridStage::ID.into(),
            model: "cloud".into(),
            native_tool_calls_only: true,
            capabilities: CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]),
            ..Default::default()
        };
        let prompt = "local-context: perform a task";
        let binding = harness.bind_structured_run(&session, prompt, "perform a task", &options)?;
        let result = harness.run_structured_in_session(
            &mut session,
            prompt,
            &options,
            &CancellationToken::new(),
            binding,
            &Allow,
        );
        assert_eq!(
            (
                local.count.load(Ordering::SeqCst),
                cloud.count.load(Ordering::SeqCst),
                effects.load(Ordering::SeqCst)
            ),
            counts,
            "{case}: {result:?}"
        );
        assert_eq!(stage.handed_off(), counts.1 != 0);
        result
    }
    #[test]
    fn prior_effect_is_not_replayed_and_cloud_continues_with_bound_history() {
        assert_eq!(run("effect", (2, 2, 1)).unwrap().output, "finished");
    }
    #[test]
    fn gateway_denial_is_terminal() {
        assert_eq!(
            run("cloud-error", (1, 1, 0)).unwrap_err().operation,
            "gateway.refused"
        );
    }
    #[test]
    fn only_exact_adapter_failure_without_a_proposal_allows_handoff() {
        for case in ["tool-error", "cancel", "wrong-op", "wrong-tag", "retryable"] {
            assert!(run(case, (1, 0, 0)).is_err());
        }
        assert_eq!(
            run("prose", (1, 0, 0)).unwrap().output,
            "local_finish=length_no_call"
        );
        assert!(run("length-finish", (1, 0, 0)).is_err());
    }
    #[test]
    fn hybrid_buffer_limits_and_inconsistent_finish_do_not_trigger_cloud() {
        for case in ["overflow", "bad-finish"] {
            assert!(run(case, (1, 0, 0)).is_err());
        }
    }
}
