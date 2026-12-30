//! Scripted provider replies. Real G12S dispatch, permissions, filesystem and readback.
use super::*;
use inbharat_harness_core::{
    providers::{
        ConfirmationOutcome, HybridStage, PermissionDecision, PermissionProvider,
        StaticConfirmationProvider,
    },
    runtime::{StructuredRunAuthorizer, StructuredRunScope},
    tools::{ReadFileTool, WriteFileTool},
    *,
};
use serde_json::Value as Json;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
const RAW: &str = "Prepare a short report using both notes and check it.";
struct Fixture {
    round: AtomicUsize,
    mode: &'static str,
    target: Target,
}
fn fixture_model(target: Target) -> &'static str {
    if target == Target::Sarvam { "deepseekv4-pro" } else { "qualified" }
}
impl PermissionProvider for Fixture {
    fn authorize(&self, _: &str, _: Capability, _: &str) -> HarnessResult<PermissionDecision> {
        Ok(PermissionDecision::Allow)
    }
}
impl StructuredRunAuthorizer for Fixture {
    fn authorize(&self, s: &StructuredRunScope) -> HarnessResult<()> {
        assert_eq!(s.raw_user, RAW);
        Ok(())
    }
}
impl Scope for Fixture {
    fn seal(&self,_:Frame<'_>)->bool { true } // synthetic exchange only
    fn live(&self, _: &str, _: u32, raw: &str, t: Target, m: &str) -> bool {
        raw == RAW && t == self.target && m == fixture_model(t)
    }
    fn expose(&self, id: &str) -> bool {
        matches!(id, "fs.read" | "fs.write")
    }
    fn permit_batch(&self, _: &str, calls: &[(String, String, String)]) -> bool {
        self.mode != "deny"
            && calls.iter().all(|(_, t, a)| {
                let v: Json = serde_json::from_str(a).unwrap();
                matches!(
                    (t.as_str(), v["path"].as_str()),
                    ("fs.read", Some("a.txt" | "b.txt" | "out.txt"))
                        | ("fs.write", Some("out.txt"))
                )
            })
    }
    fn project(&self, _: &ToolExchangeCall, j: &str, _: bool) -> Option<Json> {
        if self.mode == "withhold" {
            None
        } else {
            serde_json::from_str(j).ok()
        }
    }
}
impl Exchange for Fixture {
    fn exchange(
        &self,
        p: Prepared,
        a: &[(String, String)],
        c: &CancellationToken,
    ) -> Result<Decoded, &'static str> {
        let n = self.round.fetch_add(1, SeqCst);
        let b: Json = serde_json::from_slice(p.payload()).unwrap();
        if p.target() == Target::Sarvam {
            assert_eq!(b["tools"].as_array().unwrap().len(), a.len());
            assert_eq!(b["tool_choice"], "auto");
        }
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs[0]["content"], RAW);
        assert!(!b.to_string().contains("private-assembly"));
        assert_eq!(p.target(), self.target);
        assert_eq!(p.input_bytes(), p.payload().len());
        if p.target() == Target::OpenRouter {
            assert_eq!(b["provider"]["allow_fallbacks"], false)
        }
        if p.target() == Target::OllamaCloud {
            assert_eq!(b["max_tokens"], 2048)
        }
        let call = |id: &str, t: &str, args: Json| json!({"type":"function","id":id,"function":{"name":a.iter().find(|v|v.1==t).unwrap().0,"arguments":args.to_string()}});
        let result = |id: &str| -> Json {
            serde_json::from_str(
                msgs.iter().find(|m| m["tool_call_id"] == id).unwrap()["content"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap()
        };
        let mut msg = json!({"role":"assistant","content":null});
        match n {
            0 => {
                if self.mode == "cancel" {
                    c.cancel(CancelCause::User);
                }
                if self.mode == "hybrid" {
                    assert!(msgs[1]["content"]
                        .as_str()
                        .unwrap()
                        .contains("earlier-progress"));
                    assert!(!b.to_string().contains("local-only.txt"));
                }
                msg["tool_calls"] = json!([
                    call("one", "fs.read", json!({"path":"a.txt"})),
                    call("two", "fs.read", json!({"path":"b.txt"}))
                ]);
            }
            1 => {
                assert_eq!(result("one"), "north");
                assert_eq!(result("two"), "east");
                let text = format!(
                    "{}-{}",
                    result("one").as_str().unwrap(),
                    result("two").as_str().unwrap()
                );
                msg["tool_calls"] = json!([call(
                    "write",
                    "fs.write",
                    json!({"path":"out.txt","content":text})
                )]);
            }
            2 => {
                let write = result("write");
                if self.mode == "read-only" {
                    assert_eq!(write["verified"], false);
                    assert_eq!(write["tool"], "fs.write");
                } else {
                    assert_eq!(write["bytes"], 10);
                }
                msg["tool_calls"] = json!([call("verify", "fs.read", json!({"path":"out.txt"}))]);
            }
            3 => {
                if self.mode == "read-only" {
                    let verify = result("verify");
                    assert_eq!(verify["verified"], false);
                    assert_eq!(verify["tool"], "fs.read");
                    msg["content"] = json!("The write was denied, so I could not verify the file.");
                } else {
                    assert_eq!(result("verify"), "north-east");
                    msg["content"] = json!("The readback was north-east.");
                }
            }
            _ => panic!("unexpected retry"),
        }
        let reason = if self.mode == "truncated" {
            "length"
        } else if n == 3 {
            "stop"
        } else {
            "tool_calls"
        };
        let reply = json!({"model":fixture_model(self.target),"choices":[{"index":0,"message":msg,"finish_reason":reason}]});
        super::super::sb22_codec::decode(&serde_json::to_vec(&reply).unwrap(), p.model(), a)
    }
}
struct Local(AtomicUsize);
impl ModelProvider for Local {
    fn stream_hybrid_local(
        &self,
        r: &ModelRequest,
        c: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        self.stream(r, c, sink) // Test fixture: no auxiliary emitter.
    }
    fn id(&self) -> &str {
        "fixture-local"
    }
    fn models(&self) -> Vec<String> {
        vec!["small".into()]
    }
    fn stream(
        &self,
        r: &ModelRequest,
        _: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        assert_eq!(r.model, "small");
        match self.0.fetch_add(1, SeqCst) {
            0 => {
                sink(ModelChunk::ToolCall {
                    block: 0,
                    call_id: "before".into(),
                    tool_id: "fs.read".into(),
                    arguments: r#"{"path":"local-only.txt"}"#.into(),
                })?;
                Ok(ModelResponse {
                    text: String::new(),
                    finish: FinishReason::ToolCalls,
                    input_units: None,
                    output_units: None,
                    provider_request_id: None,
                })
            }
            1 => Err(Failure::new(
                ErrorCode::BudgetExceeded,
                FailureClass::Resource,
                "pai.model.decode",
                "fixture",
            )
            .with_detail("local_finish", "length_no_call")),
            _ => panic!("local reentry"),
        }
    }
}
// Feed the real Gateway a changed registry on round 2, after real reads.
struct Drift(Arc<Stage>, &'static str);
impl ModelProvider for Drift {
    fn id(&self) -> &str {
        self.0.id()
    }
    fn models(&self) -> Vec<String> {
        self.0.models()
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
        panic!("legacy")
    }
    fn stream_structured(
        &self,
        r: &ModelRequest,
        h: &StructuredToolHistory,
        c: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<StructuredReply> {
        let mut changed = r.clone();
        if !h.batches().is_empty() {
            assert_eq!(changed.tools.len(), 2);
            match self.1 {
                "reorder" => changed.tools.reverse(),
                "removed" => changed.tools.retain(|t| t.id != "fs.read"),
                "schema" => changed.tools[0].input_schema = "{}".into(),
                _ => unreachable!(),
            }
        }
        self.0.stream_structured(&changed, h, c, sink)
    }
}
fn exercise(mode: &'static str, target: Target) {
    let root =
        std::env::temp_dir().join(format!("sb22-{}-{}-{target:?}", std::process::id(), mode));
    std::fs::create_dir(&root).unwrap();
    for (name, text) in [
        ("a.txt", "north"),
        ("b.txt", "east"),
        ("local-only.txt", "earlier-progress"),
    ] {
        std::fs::write(root.join(name), text).unwrap();
    }
    let f = Arc::new(Fixture {
        round: AtomicUsize::new(0),
        mode,
        target,
    });
    let stage =
        Arc::new(Stage::new(target, fixture_model(target).into(), 2048, f.clone(), f.clone()).unwrap());
    let local = Arc::new(Local(AtomicUsize::new(0)));
    let provider: Arc<dyn ModelProvider> = if mode == "hybrid" {
        Arc::new(HybridStage::new(local.clone(), "small", stage, "qualified").unwrap())
    } else if matches!(mode, "reorder" | "removed" | "schema") {
        Arc::new(Drift(stage, mode))
    } else {
        stage
    };
    let opts = RunOptions {
        provider: provider.id().into(),
        model: fixture_model(target).into(),
        explicit_level: Some(ExecutionLevel::L2),
        native_tool_calls_only: true,
        capabilities: CapabilitySet::from_slice(&[
            Capability::Model,
            Capability::FileRead,
            Capability::FileWrite,
        ]),
        ..Default::default()
    };
    let harness = HarnessBuilder::local_embedded(&root)
        .unwrap()
        .permission_provider(f.clone())
        .sandbox_provider(Arc::new(providers::LocalFenceSandboxProvider {
            granted: if mode == "read-only" {
                CapabilitySet::from_slice(&[Capability::FileRead])
            } else {
                opts.capabilities.clone()
            },
        }))
        .confirmation_provider(Arc::new(StaticConfirmationProvider {
            outcome: ConfirmationOutcome::AllowedOnce,
        }))
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap()
        .register_tool(Arc::new(WriteFileTool::default()))
        .unwrap();
    let mut s = Session::in_memory().unwrap();
    let prompt = format!("private-assembly\n{RAW}");
    let out = run_bound(
        harness,
        provider,
        &mut s,
        &prompt,
        RAW,
        &opts,
        &CancellationToken::new(),
        f.as_ref(),
    );
    if matches!(mode, "happy" | "hybrid") {
        let o = out.unwrap();
        assert_eq!(o.output, "The readback was north-east.");
        assert_eq!(
            std::fs::read_to_string(root.join("out.txt")).unwrap(),
            "north-east"
        );
        assert_eq!(f.round.load(SeqCst), 4);
        assert_eq!(local.0.load(SeqCst), if mode == "hybrid" { 2 } else { 0 });
        assert_eq!(
            s.events()
                .iter()
                .filter(|e| matches!(&e.data,EventData::ToolCall{tool_id,..}if tool_id=="fs.write"))
                .count(),
            1
        );
    } else {
        if mode == "read-only" {
            let o = out.expect("read-only denial is reported as an honest final answer");
            assert!(o.output.contains("denied"), "{}", o.output);
        } else {
            assert!(out.is_err());
        }
        assert_eq!(
            f.round.load(SeqCst),
            if mode == "read-only" { 4 } else { 1 }
        );
        assert!(!root.join("out.txt").exists());
        if matches!(mode, "reorder" | "removed" | "schema") {
            assert_eq!(
                s.events()
                    .iter()
                    .filter(
                        |e| matches!(&e.data, EventData::ToolCall{tool_id,..} if tool_id=="fs.read")
                    )
                    .count(),
                2
            );
        } else if mode != "withhold" && mode != "read-only" {
            assert!(!s
                .events()
                .iter()
                .any(|e| matches!(e.data, EventData::ToolCall { .. })));
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn cloud_real_multicall_and_readback() {
    for t in [
        Target::OpenRouter,
        Target::OpenRouter,
        Target::Sarvam,
        Target::OllamaCloud,
    ] {
        exercise("happy", t)
    }
}
#[test]
fn hybrid_local_receipt_then_cloud_led_read_write_read() {
    exercise("hybrid", Target::OpenRouter)
}
#[test]
fn no_replay_or_egress_after_hold() {
    for m in ["truncated", "cancel", "deny", "withhold", "read-only"] {
        exercise(m, Target::OpenRouter)
    }
}

#[test]
fn stage_rejects_alias_reorder_before_second_exchange() {
    exercise("reorder", Target::OpenRouter)
}
#[test]
fn stage_rejects_alias_disappearance_before_second_exchange() {
    exercise("removed", Target::OpenRouter)
}
#[test]
fn stage_rejects_schema_change_before_second_exchange() {
    exercise("schema", Target::OpenRouter)
}

struct ZeroLimit {
    body: std::sync::Mutex<Option<Json>>,
}
impl PermissionProvider for ZeroLimit {
    fn authorize(&self, _: &str, _: Capability, _: &str) -> HarnessResult<PermissionDecision> {
        Ok(PermissionDecision::Allow)
    }
}
impl StructuredRunAuthorizer for ZeroLimit {
    fn authorize(&self, _: &StructuredRunScope) -> HarnessResult<()> {
        Ok(())
    }
}
impl Scope for ZeroLimit {
    fn seal(&self, _: Frame<'_>) -> bool { true }
    fn live(&self, _: &str, _: u32, raw: &str, t: Target, m: &str) -> bool {
        raw == RAW && t == Target::OpenRouter && m == "qualified"
    }
    fn expose(&self, id: &str) -> bool { matches!(id, "fs.read" | "browser.act") }
    fn permit_batch(&self, _: &str, _: &[(String, String, String)]) -> bool { true }
    fn project(&self, _: &ToolExchangeCall, j: &str, _: bool) -> Option<Json> {
        serde_json::from_str(j).ok()
    }
}
impl Exchange for ZeroLimit {
    fn exchange(
        &self,
        p: Prepared,
        _: &[(String, String)],
        _: &CancellationToken,
    ) -> Result<Decoded, &'static str> {
        *self.body.lock().unwrap() = Some(serde_json::from_slice(p.payload()).unwrap());
        Ok(Decoded {
            text: Some("ok".into()),
            calls: vec![],
            assistant: json!({"role":"assistant","content":"ok"}),
            input: Some(1),
            output: Some(1),
            cached_input: None,
            reasoning: None,
        })
    }
}
#[test]
fn provider_default_output_omits_limit_and_browser_act_is_exposable() {
    let root = std::env::temp_dir().join(format!("sb22-zero-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let scope = Arc::new(ZeroLimit { body: std::sync::Mutex::new(None) });
    let stage = Arc::new(Stage::new(Target::OpenRouter, "qualified".into(), 0, scope.clone(), scope.clone()).unwrap());
    let tools = vec![
        inbharat_harness_core::providers::ModelTool {
            id: "browser.act".into(),
            description: "browser".into(),
            input_schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#.into(),
        },
        inbharat_harness_core::providers::ModelTool {
            id: "fs.read".into(),
            description: "read".into(),
            input_schema: r#"{"type":"object","properties":{},"additionalProperties":false}"#.into(),
        },
    ];
    let filtered = stage.structured_tool_filter(tools).unwrap();
    assert_eq!(filtered.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), vec!["browser.act", "fs.read"]);
    let opts = RunOptions {
        provider: "sb22-cloud".into(),
        model: "qualified".into(),
        explicit_level: Some(ExecutionLevel::L2),
        native_tool_calls_only: true,
        capabilities: CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]),
        ..Default::default()
    };
    let harness = HarnessBuilder::local_embedded(&root)
        .unwrap()
        .permission_provider(scope.clone())
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap();
    let mut session = Session::in_memory().unwrap();
    let out = run_bound(harness, stage, &mut session, RAW, RAW, &opts, &CancellationToken::new(), scope.as_ref()).unwrap();
    assert_eq!(out.output, "ok");
    let body = scope.body.lock().unwrap().clone().unwrap();
    assert!(body.get("max_tokens").is_none());
    assert!(body.get("max_completion_tokens").is_none());
    std::fs::remove_dir_all(root).unwrap();
}


#[test]
fn context_trim_drops_oldest_tool_groups_and_keeps_current_request() {
    let mut messages = vec![
        serde_json::json!({"role":"user","content":"current request"}),
        serde_json::json!({"role":"assistant","content":null,"tool_calls":[{"id":"call-1","type":"function","function":{"name":"op_0","arguments":"{}"}}]}),
        serde_json::json!({"role":"tool","tool_call_id":"call-1","content":"x".repeat(20000)}),
        serde_json::json!({"role":"assistant","content":null,"tool_calls":[{"id":"call-2","type":"function","function":{"name":"op_0","arguments":"{}"}}]}),
        serde_json::json!({"role":"tool","tool_call_id":"call-2","content":"newest"}),
    ];
    let tools = vec![serde_json::json!({"type":"function","function":{"name":"op_0","description":"d","parameters":{"type":"object"}}})];
    trim_messages_to_context(&mut messages, Some(2048), 512, &tools);
    assert_eq!(messages[0]["content"], "current request");
    assert!(messages.iter().any(|m| m["content"].as_str().is_some_and(|s| s.contains("Earlier tool results omitted"))));
    assert!(messages.iter().any(|m| m["content"] == "newest"));
    assert!(!messages.iter().any(|m| m["content"].as_str().is_some_and(|s| s.contains("xxxx"))));
}
