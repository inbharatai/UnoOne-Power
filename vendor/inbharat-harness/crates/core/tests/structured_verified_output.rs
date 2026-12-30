use inbharat_harness_core::{
    CancellationToken, Capability, CapabilitySet, EventData, ExecutionLevel, HarnessBuilder,
    HarnessResult, RunOptions, Session, Value,
    providers::{
        FinishReason, ModelChunk, ModelProvider, ModelRequest, ModelResponse, PermissionDecision,
        PermissionProvider,
    },
    runtime::{StructuredRunAuthorizer, StructuredRunScope},
    tool_exchange::{HostToolStatus, StructuredReply, StructuredToolHistory, WireCallIdentity},
    tools::{ReadFileTool, Tool, ToolArguments, ToolContext, ToolManifest, ToolOutput},
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Default)]
struct Gateway {
    rounds: AtomicUsize,
    history: Mutex<Option<StructuredToolHistory>>,
}
impl ModelProvider for Gateway {
    fn id(&self) -> &str {
        "verified-fixture"
    }
    fn models(&self) -> Vec<String> {
        vec!["fixture".into()]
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
        panic!("no fallback")
    }
    fn stream_structured(
        &self,
        req: &ModelRequest,
        history: &StructuredToolHistory,
        _: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<StructuredReply> {
        assert!(req.system.is_empty());
        assert!(req.messages.iter().all(|m| !m.content.contains("secret-")));
        assert!(!format!("{history:?}").contains("secret-"));
        let proposals: &[(&str, &str)] = match self.rounds.fetch_add(1, Ordering::SeqCst) {
            0 => &[
                ("one", "test.alpha"),
                ("blocked", "test.denied"),
                ("two", "test.beta"),
            ],
            1 => {
                *self.history.lock().unwrap() = Some(history.clone());
                &[]
            }
            2 => {
                assert!(history.batches().is_empty());
                &[("fresh", "test.alpha"), ("two", "test.beta")]
            }
            _ => panic!("unexpected continuation"),
        };
        let mut identities = vec![];
        for (block, &(id, tool)) in proposals.iter().enumerate() {
            sink(ModelChunk::ToolCall {
                block: block as u32,
                call_id: id.into(),
                tool_id: tool.into(),
                arguments: format!(r#"{{"slot":{block}}}"#),
            })?;
            identities.push(WireCallIdentity {
                call_id: id.into(),
                item_id: None,
                signature: None,
            });
        }
        let finish = if proposals.is_empty() {
            FinishReason::Stop
        } else {
            FinishReason::ToolCalls
        };
        Ok(StructuredReply {
            response: ModelResponse {
                text: "done".into(),
                finish,
                input_units: None,
                output_units: None,
                provider_request_id: None,
            },
            identities,
        })
    }
}
struct Policy;
impl StructuredRunAuthorizer for Policy {
    fn authorize(&self, _: &StructuredRunScope<'_>) -> HarnessResult<()> {
        Ok(())
    }
}
impl PermissionProvider for Policy {
    fn authorize(&self, _: &str, _: Capability, tool: &str) -> HarnessResult<PermissionDecision> {
        Ok(if tool == "test.denied" {
            PermissionDecision::Deny {
                rule_id: "fixture".into(),
                reason: "secret-denial".into(),
            }
        } else {
            PermissionDecision::Allow
        })
    }
}
struct FixtureTool(ToolManifest, Arc<AtomicUsize>);
impl Tool for FixtureTool {
    fn manifest(&self) -> &ToolManifest {
        &self.0
    }
    fn validate_arguments(&self, _: &ToolArguments) -> HarnessResult<()> {
        Ok(())
    }
    fn execute(&self, args: &ToolArguments, _: &ToolContext<'_>) -> HarnessResult<ToolOutput> {
        self.1.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput {
            value: Value::Object(BTreeMap::from([
                (
                    "tool".into(),
                    Value::String(format!("secret-{}", self.0.id)),
                ),
                ("slot".into(), args["slot"].clone()),
            ])),
            model_content: "secret-presentation".into(),
            presentation: BTreeMap::new(),
        })
    }
}
#[test]
fn only_exact_verified_values_are_available_and_stale_batch_is_rejected_before_dispatch() {
    let gateway = Arc::new(Gateway::default());
    let count = Arc::new(AtomicUsize::new(0));
    let mut builder = HarnessBuilder::local_embedded(std::env::temp_dir())
        .unwrap()
        .permission_provider(Arc::new(Policy))
        .register_model(gateway.clone())
        .unwrap();
    for id in ["test.alpha", "test.denied", "test.beta"] {
        let mut manifest = ReadFileTool::default().manifest().clone();
        manifest.id = id.into();
        builder = builder
            .register_tool(Arc::new(FixtureTool(manifest, count.clone())))
            .unwrap();
    }
    let harness = builder.build();
    let options = RunOptions {
        provider: "verified-fixture".into(),
        model: "fixture".into(),
        explicit_level: Some(ExecutionLevel::L2),
        capabilities: CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]),
        native_tool_calls_only: true,
        ..Default::default()
    };
    let run = |session: &mut Session| {
        let prompt = "inspect target";
        let binding = harness
            .bind_structured_run(session, prompt, prompt, &options)
            .unwrap();
        harness.run_structured_in_session(
            session,
            prompt,
            &options,
            &CancellationToken::new(),
            binding,
            &Policy,
        )
    };
    let mut session = Session::in_memory().unwrap();
    run(&mut session).unwrap();
    let history = gateway.history.lock().unwrap().take().unwrap();
    let calls = &history.batches()[0].calls;
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1].outcome, HostToolStatus::Denied);
    assert_eq!(calls[1].verified_output(), None);
    for i in [0, 2] {
        let call = &calls[i];
        let HostToolStatus::Verified {
            result_chain,
            verification_chain,
        } = &call.outcome
        else {
            panic!("missing receipt")
        };
        let expected = format!(r#"{{"slot":{i},"tool":"secret-{}"}}"#, call.tool_id);
        assert_eq!(call.verified_output(), Some(expected.as_str()));
        assert!(session.events().windows(2).any(|pair| {
            &pair[0].chain == result_chain && &pair[1].chain == verification_chain
            && matches!(&pair[0].data,EventData::ToolResult {call_id,tool_id,output,synthesized:false} if call_id==&call.identity.call_id && tool_id==&call.tool_id && output.to_canonical_json()==expected)
            && matches!(&pair[1].data,EventData::Verification {call_id,passed:true,..} if call_id==&call.identity.call_id)
        }));
    }
    for field in 0..4 {
        let mut edited = calls[0].clone();
        match field {
            0 => edited.identity = calls[2].identity.clone(),
            1 => edited.tool_id = calls[2].tool_id.clone(),
            2 => edited.exact_arguments_json = calls[2].exact_arguments_json.clone(),
            _ => edited.outcome = calls[2].outcome.clone(),
        }
        assert_eq!(edited.verified_output(), None);
    }
    assert_eq!(run(&mut session).unwrap_err().operation, "model.structured");
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(gateway.rounds.load(Ordering::SeqCst), 3);
}
