use inbharat_harness_core::{
    providers::{
        FinishReason, ModelChunk, ModelProvider, ModelRequest, ModelResponse, ModelRole,
        PermissionDecision, PermissionProvider,
    },
    tool_exchange::{HostToolStatus, StructuredReply, StructuredToolHistory, WireCallIdentity},
    tools::{ReadFileTool, Tool, ToolArguments, ToolContext, ToolManifest, ToolOutput},
    CancellationToken, Capability, CapabilitySet, ExecutionLevel, Failure, HarnessBuilder,
    HarnessResult, RunOptions, Value,
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

struct Fixture {
    calls: AtomicUsize,
    cancel_after_proposal: bool,
    duplicate: bool,
}
fn response(finish: FinishReason, text: &str) -> ModelResponse {
    ModelResponse {
        text: text.into(),
        finish,
        input_units: None,
        output_units: None,
        provider_request_id: None,
    }
}
impl ModelProvider for Fixture {
    fn id(&self) -> &str {
        "fixture-structured"
    }
    fn models(&self) -> Vec<String> {
        vec!["fixture".into()]
    }
    fn stream(
        &self,
        _: &ModelRequest,
        _: &CancellationToken,
        _: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        panic!("must not fall back to Local/text stream")
    }
    fn structured_tool_exchange(&self) -> bool {
        true
    }
    fn stream_structured(
        &self,
        r: &ModelRequest,
        h: &StructuredToolHistory,
        c: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<StructuredReply> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.messages.len(), 1 + h.directives().len());
        assert!(r.messages.iter().all(|m| m.role == ModelRole::User));
        for (message, directive) in r.messages[1..].iter().zip(h.directives()) {
            assert_eq!(message.content, directive.instruction());
        }
        assert_eq!(r.messages[0].role, ModelRole::User);
        assert!(r.system.is_empty());
        let user = &r.messages[0].content;
        if let Some(batch) = h.batches().last() {
            assert!(h.directives().contains(&inbharat_harness_core::tool_exchange::StructuredDirective::IncompleteToolOutcome));
            assert!(h.directives().contains(&inbharat_harness_core::tool_exchange::StructuredDirective::ResultsWithheld));
            assert!(r.messages.iter().all(|m| !m.content.contains("local private test")));
            assert_eq!(batch.calls.len(), 3);
            let a = &batch.calls[0];
            assert_eq!(a.identity.call_id, "id-0");
            assert_eq!(a.identity.item_id.as_deref(), Some("item-0"));
            assert_eq!(
                a.identity.signature.as_deref(),
                Some(&format!("signed:{user}")).map(String::as_str)
            );
            assert!(
                a.exact_arguments_json.len() > 24_000
                    && a.exact_arguments_json.ends_with("-TAIL\"}")
            );
            assert!(matches!(a.outcome, HostToolStatus::Verified { .. }));
            assert_eq!(batch.calls[1].outcome, HostToolStatus::Denied);
            assert_eq!(batch.calls[2].outcome, HostToolStatus::Failed);
            let text = "Recognized the verified result and two blocked calls.";
            sink(ModelChunk::TextDelta {
                block: 0,
                text: text.into(),
            })?;
            return Ok(StructuredReply {
                response: response(FinishReason::Stop, text),
                identities: vec![],
            });
        }
        let payload = format!("{{\"payload\":\"{}-TAIL\"}}", "x".repeat(25_000));
        let mut identities = Vec::new();
        for (n, tool_id) in ["test.success", "test.denied", "test.failed"]
            .into_iter()
            .enumerate()
        {
            let id = format!("id-{}", if self.duplicate { 0 } else { n });
            sink(ModelChunk::ToolCall {
                block: n as u32,
                call_id: id.clone(),
                tool_id: tool_id.into(),
                arguments: payload.clone(),
            })?;
            identities.push(WireCallIdentity {
                call_id: id,
                item_id: Some(format!("item-{n}")),
                signature: Some(format!("signed:{user}")),
            });
        }
        if self.cancel_after_proposal {
            c.cancel(inbharat_harness_core::CancelCause::User);
        }
        Ok(StructuredReply {
            response: response(FinishReason::ToolCalls, ""),
            identities,
        })
    }
}
struct ToolFixture {
    manifest: ToolManifest,
    executed: Arc<AtomicUsize>,
}
impl Tool for ToolFixture {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }
    fn validate_arguments(&self, _: &ToolArguments) -> HarnessResult<()> {
        Ok(())
    }
    fn execute(&self, args: &ToolArguments, _: &ToolContext<'_>) -> HarnessResult<ToolOutput> {
        self.executed.fetch_add(1, Ordering::SeqCst);
        assert!(args
            .get("payload")
            .and_then(Value::as_str)
            .unwrap()
            .ends_with("-TAIL"));
        if self.manifest.id == "test.failed" {
            return Err(Failure::invalid(
                "fixture.actual_execution",
                "test tool failed",
            ));
        }
        Ok(ToolOutput {
            value: Value::String("local private test value".into()),
            model_content: "local private test presentation".into(),
            presentation: BTreeMap::new(),
        })
    }
}
struct Permission;
impl PermissionProvider for Permission {
    fn authorize(&self, _: &str, _: Capability, tool: &str) -> HarnessResult<PermissionDecision> {
        if tool == "test.denied" {
            Ok(PermissionDecision::Deny {
                rule_id: "fixture".into(),
                reason: "test denial".into(),
            })
        } else {
            Ok(PermissionDecision::Allow)
        }
    }
}
fn setup(
    cancel: bool,
    duplicate: bool,
    failed_call_writes: bool,
) -> (
    inbharat_harness_core::Harness,
    Arc<Fixture>,
    Arc<AtomicUsize>,
) {
    let f = Arc::new(Fixture {
        calls: AtomicUsize::new(0),
        cancel_after_proposal: cancel,
        duplicate,
    });
    let count = Arc::new(AtomicUsize::new(0));
    let mut b = HarnessBuilder::local_embedded(std::env::temp_dir())
        .unwrap()
        .permission_provider(Arc::new(Permission))
        .register_model(f.clone())
        .unwrap();
    if failed_call_writes {
        b = b
            .confirmation_provider(Arc::new(inbharat_harness_core::providers::StaticConfirmationProvider {
                outcome: inbharat_harness_core::providers::ConfirmationOutcome::AllowedOnce,
            }))
            .sandbox_provider(Arc::new(inbharat_harness_core::providers::LocalFenceSandboxProvider {
                granted: CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead, Capability::FileWrite]),
            }));
    }
    for name in ["test.success", "test.denied", "test.failed"] {
        let mut m = if failed_call_writes && name == "test.failed" {
            inbharat_harness_core::tools::WriteFileTool::default().manifest().clone()
        } else {
            ReadFileTool::default().manifest().clone()
        };
        m.id = name.into();
        b = b
            .register_tool(Arc::new(ToolFixture {
                manifest: m,
                executed: count.clone(),
            }))
            .unwrap();
    }
    (b.build(), f, count)
}
fn options() -> RunOptions {
    RunOptions {
        explicit_level: Some(ExecutionLevel::L2),
        provider: "fixture-structured".into(),
        model: "fixture".into(),
        capabilities: CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]),
        native_tool_calls_only: true,
        ..Default::default()
    }
}
#[test]
fn structured_exchange_fails_closed_before_any_provider_or_tool() {
    for (cancel, duplicate) in [(false, false), (true, false), (false, true)] {
        let (h, f, executed) = setup(cancel, duplicate, false);
        let mut session = inbharat_harness_core::Session::in_memory().unwrap();
        let count = session.events().len();
        let error = h.run_in_session(&mut session, "assembled private context", &options(), &CancellationToken::new()).unwrap_err();
        assert_eq!(error.operation, "model.structured.binding");
        assert_eq!(session.events().len(), count);
        assert_eq!(f.calls.load(Ordering::SeqCst), 0);
        assert_eq!(executed.load(Ordering::SeqCst), 0);
    }
}

struct HostAuthorization;
impl inbharat_harness_core::runtime::StructuredRunAuthorizer for HostAuthorization {
 fn authorize(&self,_:&inbharat_harness_core::runtime::StructuredRunScope<'_>)->HarnessResult<()> { Ok(()) }
}
#[test]
fn authorized_duplicate_or_cancelled_batch_never_dispatches() {
 for (cancel,duplicate) in [(true,false),(false,true)] {
  let (h,f,executed)=setup(cancel,duplicate,false);let options=options();
  let mut session=inbharat_harness_core::Session::in_memory().unwrap();let prompt="current structured C";
  let binding=h.bind_structured_run(&session,prompt,prompt,&options).unwrap();
  assert!(h.run_structured_in_session(&mut session,prompt,&options,&CancellationToken::new(),binding,&HostAuthorization).is_err());
  assert_eq!(f.calls.load(Ordering::SeqCst),1);assert_eq!(executed.load(Ordering::SeqCst),0);
 }
}
#[test]
fn authorized_effect_error_stops_after_prior_success_and_denial() {
 let (h,f,executed)=setup(false,false,true);let mut options=options();
 options.capabilities=CapabilitySet::from_slice(&[Capability::Model,Capability::FileRead,Capability::FileWrite]);
 let mut session=inbharat_harness_core::Session::in_memory().unwrap();let prompt="current structured A";
 let binding=h.bind_structured_run(&session,prompt,prompt,&options).unwrap();
 let error=h.run_structured_in_session(&mut session,prompt,&options,&CancellationToken::new(),binding,&HostAuthorization).unwrap_err();
 assert_eq!(error.operation,"model.structured.effect");assert_eq!(f.calls.load(Ordering::SeqCst),1);
 assert_eq!(executed.load(Ordering::SeqCst),2);
}

#[test]
fn authorized_read_error_reports_failed_call_and_continues() {
    let (h, f, executed) = setup(false, false, false);
    let options = options();
    let mut session = inbharat_harness_core::Session::in_memory().unwrap();
    let prompt = "current structured A";
    let binding = h.bind_structured_run(&session, prompt, prompt, &options).unwrap();
    // The second model request also checks verified, denied and failed statuses.
    let result = h.run_structured_in_session(
        &mut session, prompt, &options, &CancellationToken::new(), binding, &HostAuthorization,
    ).unwrap();
    assert_eq!(f.calls.load(Ordering::SeqCst), 2);
    assert_eq!(executed.load(Ordering::SeqCst), 2);
    assert!(result.output.contains("verified result"));
}
