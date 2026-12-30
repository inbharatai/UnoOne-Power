//! Stage-3 plan-gate loop tests (2026-11-17): the two runtime seams ride the
//! REAL run loop (demand → scan → accept/corrective/reject → pre-dispatch
//! adherence → resolved dispatch → output recording → completion directive)
//! with scripted model providers, plus the default-OFF byte-parity contract.
//! Nothing here grants the model authority: the gate validates against the
//! SAME registry dispatch consults, and execute() re-checks everything
//! per call.

mod common;

use common::{ConfirmYes, TempDir};
use inbharat_harness_core::error::HarnessResult;
use inbharat_harness_core::providers::{
    Capability, CapabilitySet, FinishReason, MockModelProvider, MockStep, ModelRole,
    PermissionDecision, PermissionProvider,
};
use inbharat_harness_core::routing::ExecutionLevel;
use inbharat_harness_core::runtime::{Harness, HarnessBuilder, RunOptions};
use inbharat_harness_core::session::{EventData, Session};
use inbharat_harness_core::tools::{
    Determinism, SideEffect, Tool, ToolContext, ToolManifest, ToolOutput, ToolRegistry,
};
use inbharat_harness_core::{CancellationToken, ConfirmationMode, Failure, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

/// A zero-side-effect recorder tool: echoes everything it was ACTUALLY
/// dispatched with, so a test can assert the harness-supplied (filled)
/// arguments reached the tool rather than the model's raw text.
struct EchoRecordTool {
    manifest: ToolManifest,
}

impl Default for EchoRecordTool {
    fn default() -> Self {
        Self {
            manifest: recorder_manifest("echo.record"),
        }
    }
}

fn recorder_manifest(id: &str) -> ToolManifest {
    ToolManifest {
        id: id.to_owned(),
        version: "1.0.0".to_owned(),
        description: format!("test recorder {id}"),
        input_schema: "{\"type\":\"object\"}".to_owned(),
        output_schema: "{\"type\":\"object\"}".to_owned(),
        required_capabilities: CapabilitySet::new(),
        supported_levels: vec![ExecutionLevel::L2, ExecutionLevel::L3],
        determinism: Determinism::Deterministic,
        side_effect: SideEffect::None,
        confirmation: ConfirmationMode::Never,
        concurrency_safe: true,
        default_timeout: std::time::Duration::from_secs(10),
        max_output_bytes: 64 * 1024,
        verification: "canonical".to_owned(),
        compensation: String::new(),
    }
}

impl Tool for EchoRecordTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &BTreeMap<String, Value>) -> HarnessResult<()> {
        // Exactly the keys the plan may carry (note by the model; value by
        // the harness fill), and nothing else — so a stray key is honest.
        for key in arguments.keys() {
            if key != "note" && key != "value" {
                return Err(Failure::new(
                    inbharat_harness_core::ErrorCode::InvalidInput,
                    inbharat_harness_core::FailureClass::User,
                    "tool.validation",
                    format!("unexpected argument key \"{key}\""),
                ));
            }
        }
        if let Some(note) = arguments.get("note") {
            if note.as_str().is_none() {
                return Err(Failure::new(
                    inbharat_harness_core::ErrorCode::InvalidInput,
                    inbharat_harness_core::FailureClass::User,
                    "tool.validation",
                    "note must be a string",
                ));
            }
        }
        Ok(())
    }

    fn execute(
        &self,
        arguments: &BTreeMap<String, Value>,
        _context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        let received = arguments.clone();
        let content = Value::Object(received).to_canonical_json();
        Ok(ToolOutput {
            value: Value::Object(BTreeMap::from([(
                "received".to_owned(),
                Value::from(content.clone()),
            )])),
            model_content: content,
            presentation: BTreeMap::new(),
        })
    }
}

/// Same shape as the recorder but REQUIRES a capability, so a per-capability
/// permission provider is actually consulted by the dispatcher — the surface
/// the "preflight never substitutes for live authorization" test needs.
struct DeniableTool {
    manifest: ToolManifest,
}

impl Default for DeniableTool {
    fn default() -> Self {
        let mut manifest = recorder_manifest("deniable.read");
        manifest.required_capabilities = CapabilitySet::from_slice(&[Capability::FileRead]);
        Self { manifest }
    }
}

impl Tool for DeniableTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &BTreeMap<String, Value>) -> HarnessResult<()> {
        for key in arguments.keys() {
            if key != "note" {
                return Err(Failure::new(
                    inbharat_harness_core::ErrorCode::InvalidInput,
                    inbharat_harness_core::FailureClass::User,
                    "tool.validation",
                    format!("unexpected argument key \"{key}\""),
                ));
            }
        }
        Ok(())
    }

    fn execute(
        &self,
        _arguments: &BTreeMap<String, Value>,
        _context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        Ok(ToolOutput {
            value: Value::Object(BTreeMap::from([(
                "read".to_owned(),
                Value::String("done".to_owned()),
            )])),
            model_content: "{\"read\":\"done\"}".to_owned(),
            presentation: BTreeMap::new(),
        })
    }
}

const ANCHOR: &str = "evaluate 12*7 for the owner and record the result";

fn one_step_plan() -> String {
    format!(
        "I will do it in one step.\n```unoone-plan\n{{\"kind\":\"unoone_plan\",\"schema\":1,\
\"plan_id\":\"p-eval\",\"objective\":\"{ANCHOR}\",\"steps\":[\
{{\"step_id\":\"s1\",\"tool_id\":\"math.eval\",\"arguments\":{{\"expression\":\"12*7\"}},\
\"requires\":[],\"declared_effect\":\"none\",\"fill\":[]}}]}}\n```\nAwaiting approval."
    )
}

fn two_step_plan() -> String {
    format!(
        "```unoone-plan\n{{\"kind\":\"unoone_plan\",\"schema\":1,\
\"plan_id\":\"p-eval-2\",\"objective\":\"{ANCHOR}\",\"steps\":[\
{{\"step_id\":\"s1\",\"tool_id\":\"math.eval\",\"arguments\":{{\"expression\":\"12*7\"}},\
\"requires\":[],\"declared_effect\":\"none\",\"fill\":[]}},\
{{\"step_id\":\"s2\",\"tool_id\":\"echo.record\",\"arguments\":{{\"note\":\"computed\"}},\
\"requires\":[\"s1\"],\"declared_effect\":\"none\",\
\"fill\":[{{\"argument\":\"value\",\"step\":\"s1\",\"key\":\"result\"}}]}}]}}\n```"
    )
}

fn gate_options(anchor: Option<String>) -> RunOptions {
    RunOptions {
        explicit_level: Some(ExecutionLevel::L3),
        capabilities: CapabilitySet::from_slice(&[
            Capability::Model,
            Capability::Workspace,
            Capability::FileRead,
            Capability::FileWrite,
        ]),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        plan_gate_anchor: anchor,
        ..RunOptions::default()
    }
}

fn build_harness(model: Arc<MockModelProvider>) -> HarnessResult<Harness> {
    let harness = HarnessBuilder::local_embedded(".")?
        .register_model(model)?
        .register_tool(Arc::new(
            inbharat_harness_core::tools::BoundedEvalTool::default(),
        ))?
        .register_tool(Arc::new(EchoRecordTool::default()))?
        .confirmation_provider(Arc::new(ConfirmYes))
        .build();
    Ok(harness)
}

fn step_reasons(session: &Session) -> Vec<String> {
    session
        .events()
        .iter()
        .filter_map(|event| match &event.data {
            EventData::StepEnd { reason } => Some(reason.clone()),
            _ => None,
        })
        .collect()
}

fn synthesized_results(session: &Session) -> Vec<(String, Value)> {
    session
        .events()
        .iter()
        .filter_map(|event| match &event.data {
            EventData::ToolResult {
                call_id,
                output,
                synthesized: true,
                ..
            } => Some((call_id.clone(), output.clone())),
            _ => None,
        })
        .collect()
}

fn real_results(session: &Session) -> usize {
    session
        .events()
        .iter()
        .filter(|event| {
            matches!(
                &event.data,
                EventData::ToolResult {
                    synthesized: false,
                    ..
                }
            )
        })
        .count()
}

fn assistant_messages(session: &Session) -> Vec<String> {
    session
        .events()
        .iter()
        .filter_map(|event| match &event.data {
            EventData::AssistantMessage { content, .. } => Some(content.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn gate_on_full_flow_plans_then_executes_records_and_summarizes() -> HarnessResult<()> {
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(one_step_plan()),
        MockStep::ToolCall {
            call_id: "call-1".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("12 * 7 = 84. The evaluator returned 84.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (_outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    // The model's plan text was NOT the final answer; the summary was.
    let messages = assistant_messages(&session);
    assert_eq!(
        messages.last().map(String::as_str),
        Some("12 * 7 = 84. The evaluator returned 84.")
    );
    // Exactly one real tool result (the approved step), no vetoes.
    assert_eq!(real_results(&session), 1);
    assert!(synthesized_results(&session).is_empty());
    // The gate walked accepted → executing.
    let reasons = step_reasons(&session);
    assert!(
        reasons.iter().any(|reason| reason == "plan_gate_accepted"),
        "StepEnd reasons: {reasons:?}"
    );
    assert!(
        !reasons.iter().any(|reason| reason == "plan_gate_rejected"),
        "StepEnd reasons: {reasons:?}"
    );
    Ok(())
}

#[test]
fn gate_default_off_leaves_the_loop_untouched() -> HarnessResult<()> {
    // Same tool flow, no anchor, no plan in sight: the loop must not
    // demand, scan, veto, or record anything plan-shaped.
    let model = Arc::new(MockModelProvider::new([
        MockStep::ToolCall {
            call_id: "call-0".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("Direct answer: 84.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(None),
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "Direct answer: 84.");
    assert_eq!(real_results(&session), 1);
    let reasons = step_reasons(&session);
    assert!(
        reasons
            .iter()
            .all(|reason| !reason.starts_with("plan_gate")),
        "no plan-gate event may appear with the feature off: {reasons:?}"
    );
    assert!(synthesized_results(&session).is_empty());
    Ok(())
}

#[test]
fn gate_deviation_is_vetoed_then_the_exact_call_executes() -> HarnessResult<()> {
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(one_step_plan()),
        // First attempt: a DIFFERENT expression than the approved step.
        MockStep::ToolCall {
            call_id: "call-bad".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"1+1"}"#.to_owned(),
        },
        // Second attempt: exactly the approved call.
        MockStep::ToolCall {
            call_id: "call-good".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("Done: 84.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "Done: 84.");
    // The deviating call was refused with an honest synthesized result; the
    // exact approved call then executed.
    let synths = synthesized_results(&session);
    assert_eq!(synths.len(), 1);
    let veto_text = synths[0]
        .1
        .as_object()
        .and_then(|object| object.get("vetoed"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    assert!(veto_text.starts_with("PLAN GATE VETO"), "{veto_text}");
    assert!(veto_text.contains("arguments differ"), "{veto_text}");
    assert_eq!(real_results(&session), 1);
    // The failed deviation carries a failed Verification receipt.
    assert!(
        session.events().iter().any(|event| matches!(
            &event.data,
            EventData::Verification {
                passed: false,
                detail,
                ..
            } if detail == "plan_gate_veto"
        )),
        "a failed verification receipt must mark the veto"
    );
    Ok(())
}

#[test]
fn gate_fill_handoff_substitutes_the_recorded_value_at_dispatch() -> HarnessResult<()> {
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(two_step_plan()),
        MockStep::ToolCall {
            call_id: "call-1".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        // The model sends ONLY the keys it can know; the harness fills `value`.
        MockStep::ToolCall {
            call_id: "call-2".to_owned(),
            tool_id: "echo.record".to_owned(),
            arguments: r#"{"note":"computed"}"#.to_owned(),
        },
        MockStep::Text("Recorded the evaluator result.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "Recorded the evaluator result.");
    assert_eq!(real_results(&session), 2);
    assert!(synthesized_results(&session).is_empty());
    // The second executed call received the FILLED value (84) at dispatch —
    // the tool echoes what it actually got.
    assert!(
        session.events().iter().any(|event| matches!(
            &event.data,
            EventData::ToolResult {
                output,
                synthesized: false,
                ..
            } if output
                .as_object()
                .and_then(|object| object.get("received"))
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("\"value\":84"))
        )),
        "the fill must land 84 in the dispatched arguments"
    );
    Ok(())
}

#[test]
fn gate_rejects_invalid_plans_fail_closed_with_nothing_executed() -> HarnessResult<()> {
    // A model that cannot produce a valid plan gets the bounded corrective
    // re-asks (PLAN_MAX_CORRECTIVE = 2), then the run ends honestly with
    // nothing executed.
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(
            "Here is my plan:\n```unoone-plan\n{\"kind\":\"unoone_plan\",\"schema\":1,\
\"plan_id\":\"p-ghost\",\"objective\":\"whatever\",\"steps\":[\
{\"step_id\":\"s1\",\"tool_id\":\"ghost.tool\",\"arguments\":{},\
\"requires\":[],\"declared_effect\":\"none\",\"fill\":[]}]}\n```"
                .to_owned(),
        ),
        MockStep::Text(
            "My plan:\n```unoone-plan\n{\"kind\":\"unoone_plan\",\"schema\":1,\
\"plan_id\":\"p-broken\",\"objective\":\"whatever\",\"steps\":[\
{\"step_id\":\"S1!\",\"tool_id\":\"math.eval\",\"arguments\":{},\
\"requires\":[],\"declared_effect\":\"banana\",\"fill\":[]}]}\n```"
                .to_owned(),
        ),
        MockStep::Text(
            "Still no good plan:\n```unoone-plan\n{\"kind\":\"unoone_plan\",\"schema\":1,\
\"plan_id\":\"p-broken-2\",\"objective\":\"whatever\",\"steps\":[\
{\"step_id\":\"S2!\",\"tool_id\":\"math.eval\",\"arguments\":{},\
\"requires\":[],\"declared_effect\":\"banana\",\"fill\":[]}]}\n```"
                .to_owned(),
        ),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    // Honest, precise refusal naming the parse failure it stopped on.
    assert!(outcome.output.contains("PLAN GATE"), "{}", outcome.output);
    assert!(
        outcome.output.contains("step_id must use"),
        "{}",
        outcome.output
    );
    assert!(
        outcome.output.contains("no step was dispatched"),
        "{}",
        outcome.output
    );
    // NOTHING was executed anywhere in the run.
    assert_eq!(real_results(&session), 0);
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| matches!(&event.data, EventData::ToolCall { .. }))
            .count(),
        0
    );
    assert!(
        step_reasons(&session)
            .iter()
            .any(|reason| reason == "plan_gate_rejected")
    );
    Ok(())
}

// Codex RespondToModel port (2026-11-21): the bounded corrective re-asks are
// a teaching pass — the model's next request carries the failure reason AND
// the exact card contract (content_slot rules included), replacing the
// driver-composed resends the LEG-3 staging session relied on.
#[test]
fn corrective_directives_reach_the_model_with_the_card_contract() -> HarnessResult<()> {
    let mock = Arc::new(MockModelProvider::new([
        MockStep::Text("I will just write the file now".to_owned()),
        MockStep::Text("sure, writing now".to_owned()),
        MockStep::Text("still no plan — done talking".to_owned()),
    ]));
    let harness = build_harness(mock.clone())?;
    // Two corrective legs then fail-closed; the run's end shape is already
    // covered by gate_rejects_invalid_plans_fail_closed above.
    let _ = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    );
    let directives: Vec<String> = mock
        .requests()
        .iter()
        .flat_map(|request| request.messages.iter())
        .filter(|message| message.role == ModelRole::User)
        .map(|message| message.content.clone())
        .filter(|content| content.contains("PLAN GATE: your plan was not accepted"))
        .collect();
    assert!(
        directives.len() >= 2,
        "two corrective legs, got {}: {directives:?}",
        directives.len()
    );
    for directive in &directives {
        assert!(
            directive.contains("Emit ONE corrected card"),
            "{directive:?}"
        );
        assert!(directive.contains("content_slot"), "{directive:?}");
        assert!(
            directive.contains("arguments objects carry ONLY"),
            "{directive:?}"
        );
    }
    Ok(())
}

#[test]
fn gate_refuses_tool_calls_before_approval() -> HarnessResult<()> {
    // The mandate: nothing may execute before the plan is approved. A model
    // that jumps straight to tool calls is refused until a plan validates.
    let model = Arc::new(MockModelProvider::new([
        MockStep::ToolCall {
            call_id: "call-early".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text(one_step_plan()),
        MockStep::ToolCall {
            call_id: "call-late".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("84.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "84.");
    // Exactly ONE veto: the pre-approval call. The post-approval call is the
    // only real execution.
    let synths = synthesized_results(&session);
    assert_eq!(synths.len(), 1);
    assert_eq!(real_results(&session), 1);
    let veto_text = synths[0]
        .1
        .as_object()
        .and_then(|object| object.get("vetoed"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(veto_text.contains("no approved plan"), "{veto_text}");
    Ok(())
}

#[test]
fn gate_round_two_continues_the_same_executing_plan() -> HarnessResult<()> {
    // Goal-loop round 2 (verifier retry) must keep enforcing the SAME plan,
    // not re-demand a plan — the gate lives across rounds, and round
    // boundaries are not authority boundaries.
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(one_step_plan()),
        MockStep::ToolCall {
            call_id: "call-1".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("84 computed within the approved plan.".to_owned()),
    ]));
    // A tool-verifier that REFUSES the first round's output forces round 2.
    struct FirstRoundRefuses {
        calls: std::sync::atomic::AtomicU32,
    }
    impl inbharat_harness_core::providers::VerificationProvider for FirstRoundRefuses {
        fn verify(&self, _tool_id: &str, _arguments: &Value, _output: &Value) -> HarnessResult<()> {
            let round = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if round == 0 {
                Err(Failure::new(
                    inbharat_harness_core::ErrorCode::VerificationFailed,
                    inbharat_harness_core::FailureClass::Execution,
                    "goal.complete",
                    "first round deliberately fails verification",
                ))
            } else {
                Ok(())
            }
        }
    }
    let harness = HarnessBuilder::local_embedded(".")?
        .register_model(model)?
        .register_tool(Arc::new(
            inbharat_harness_core::tools::BoundedEvalTool::default(),
        ))?
        .register_tool(Arc::new(EchoRecordTool::default()))?
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(FirstRoundRefuses {
            calls: std::sync::atomic::AtomicU32::new(0),
        }))
        .build();
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "84 computed within the approved plan.");
    // Round 2 continued the SAME plan: the step executed exactly once across
    // both rounds, with no re-scanned plan and no deviations.
    assert_eq!(real_results(&session), 1);
    assert!(synthesized_results(&session).is_empty());
    assert!(
        !step_reasons(&session)
            .iter()
            .any(|reason| reason.contains("plan_gate_rejected"))
    );
    Ok(())
}

#[test]
fn gate_permission_revocation_after_approval_still_runs_nothing() -> HarnessResult<()> {
    // The preflight NEVER substitutes for live authorization: deny every
    // dispatched call even though the gate called the step "ready" —
    // execute() re-checks authorization per call, non-bypassably.
    struct DenyEverything;
    impl PermissionProvider for DenyEverything {
        fn authorize(
            &self,
            _actor: &str,
            _capability: Capability,
            _resource: &str,
        ) -> HarnessResult<PermissionDecision> {
            Ok(PermissionDecision::Deny {
                rule_id: "test-revoke".to_owned(),
                reason: "capability grant revoked after planning".to_owned(),
            })
        }
    }
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(format!(
            "```unoone-plan
{{\"kind\":\"unoone_plan\",\"schema\":1,\"plan_id\":\"p-revoke\",\"objective\":\"{ANCHOR}\",\"steps\":[{{\"step_id\":\"s1\",\"tool_id\":\"deniable.read\",\"arguments\":{{\"note\":\"x\"}},\"requires\":[],\"declared_effect\":\"none\",\"fill\":[]}}]}}
```"
        )),
        MockStep::ToolCall {
            call_id: "call-1".to_owned(),
            tool_id: "deniable.read".to_owned(),
            arguments: r#"{"note":"x"}"#.to_owned(),
        },
        MockStep::Text("I saw the refusal in the tool result.".to_owned()),
    ]));
    let harness = HarnessBuilder::local_embedded(".")?
        .register_model(model)?
        .register_tool(Arc::new(
            inbharat_harness_core::tools::BoundedEvalTool::default(),
        ))?
        .register_tool(Arc::new(EchoRecordTool::default()))?
        .register_tool(Arc::new(DeniableTool::default()))?
        .confirmation_provider(Arc::new(ConfirmYes))
        .permission_provider(Arc::new(DenyEverything))
        .build();
    let (_outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    // Nothing truly executed: zero successful verifications, and the one
    // dispatched call carries the honest permission_denied error receipt
    // plus a failed verification record. The preflight approval did NOT
    // substitute for (or bypass) the live authorization check.
    let successes = session
        .events()
        .iter()
        .filter(|event| matches!(&event.data, EventData::Verification { passed: true, .. }))
        .count();
    assert_eq!(successes, 0, "a revoked call must never verify as passed");
    assert!(session.events().iter().any(|event| matches!(
        &event.data,
        EventData::ToolResult { output, .. }
            if output
                .as_object()
                .and_then(|object| object.get("error"))
                .and_then(Value::as_str)
                .is_some_and(|text| text.contains("permission_denied"))
    )));
    assert!(session.events().iter().any(|event| matches!(
        &event.data,
        EventData::Verification { passed: false, detail, .. } if detail == "permission_denied"
    )));
    Ok(())
}

#[test]
fn gate_cancellation_before_execution_leaves_nothing_recorded() -> HarnessResult<()> {
    let token = CancellationToken::new();
    token.cancel(inbharat_harness_core::CancelCause::User);
    let model = Arc::new(MockModelProvider::new([MockStep::Text(one_step_plan())]));
    let harness = build_harness(model)?;
    let result = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &token,
    );
    assert!(
        result.is_err(),
        "a cancelled run must fail, never emit a plan or execute anything"
    );
    Ok(())
}

#[test]
fn gate_validates_the_same_registry_the_model_sees() -> HarnessResult<()> {
    // The gate validates against the same registry dispatch consults: both
    // fixture tools are visible to the model surface at L3, so a validated
    // plan can never reference an invisible tool and vice versa.
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(
        inbharat_harness_core::tools::BoundedEvalTool::default(),
    ))?;
    registry.register(Arc::new(EchoRecordTool::default()))?;
    let visible = registry.visible(
        ExecutionLevel::L3,
        &CapabilitySet::from_slice(&[Capability::Model]),
    );
    let ids: Vec<String> = visible
        .into_iter()
        .map(|manifest| manifest.id.clone())
        .collect();
    assert!(ids.contains(&"math.eval".to_owned()));
    assert!(ids.contains(&"echo.record".to_owned()));
    Ok(())
}

#[test]
fn tool_call_finish_while_awaiting_the_plan_consumes_the_corrective_budget() -> HarnessResult<()> {
    // A model that emits tool calls before any plan then answers in prose:
    // the call is vetoed once (awaiting), the prose starts the corrective
    // path, the script runs dry, and the run fails honestly — never execute.
    let model = Arc::new(MockModelProvider::new([
        MockStep::ToolCall {
            call_id: "c-1".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("done, no plan".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let result = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    );
    // The script exhausts after the corrective re-ask; the run must not have
    // executed anything real in the meantime.
    let (_outcome, session) = match result {
        Ok(pair) => pair,
        Err(_) => return Ok(()),
    };
    assert_eq!(real_results(&session), 0);
    assert!(
        !synthesized_results(&session).is_empty()
            || !step_reasons(&session)
                .iter()
                .any(|reason| reason.starts_with("plan_gate")),
    );
    let _ = FinishReason::Stop;
    Ok(())
}

#[allow(dead_code)]
fn temp_dir_is_required_by_common(_temp: &TempDir) {}

// ---------------------------------------------------------------------------
// Stage-3 (2026-11-18, owner sequence item 2) — plan-VALIDATION overhead,
// measured to microsecond resolution across repeated trials (the S2 lesson:
// never report a single-shot millisecond rounding). validate_plan is
// CPU-only — zero model inference, zero tool execution, zero I/O — so the
// numbers here are the gate's OWN share, cleanly separate from the model's
// ~3.5 s inference (consult E2E decomposition) and tool execution.
#[cfg(test)]
mod plan_validation_overhead {
    use inbharat_harness_core::budget::BudgetLimits;
    use inbharat_harness_core::plan::{parse_plan_spec, validate_plan};
    use inbharat_harness_core::providers::{Capability, CapabilitySet};
    use inbharat_harness_core::routing::ExecutionLevel;
    use inbharat_harness_core::tools::{
        ConfirmationMode, Determinism, SideEffect, Tool, ToolContext, ToolManifest, ToolOutput,
        ToolRegistry,
    };
    use inbharat_harness_core::{HarnessResult, Value};
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// A write-shaped fixture whose manifest demands capabilities a chosen
    /// bench run does NOT carry (the invalid-permission shape).
    struct BenchWriteTool {
        manifest: ToolManifest,
    }

    impl Default for BenchWriteTool {
        fn default() -> Self {
            Self {
                manifest: ToolManifest {
                    id: "bench.write".to_owned(),
                    version: "1.0.0".to_owned(),
                    description: "overhead bench write fixture".to_owned(),
                    input_schema: "{\"type\":\"object\"}".to_owned(),
                    output_schema: "{\"type\":\"object\"}".to_owned(),
                    required_capabilities: CapabilitySet::from_slice(&[
                        Capability::FileWrite,
                        Capability::Workspace,
                    ]),
                    supported_levels: vec![ExecutionLevel::L2, ExecutionLevel::L3],
                    determinism: Determinism::Deterministic,
                    side_effect: SideEffect::Write,
                    confirmation: ConfirmationMode::OnSideEffect,
                    concurrency_safe: true,
                    default_timeout: Duration::from_secs(10),
                    max_output_bytes: 64 * 1024,
                    verification: "canonical".to_owned(),
                    compensation: String::new(),
                },
            }
        }
    }

    impl Tool for BenchWriteTool {
        fn manifest(&self) -> &ToolManifest {
            &self.manifest
        }
        fn validate_arguments(&self, _arguments: &BTreeMap<String, Value>) -> HarnessResult<()> {
            Ok(())
        }
        fn execute(
            &self,
            _arguments: &BTreeMap<String, Value>,
            _context: &ToolContext<'_>,
        ) -> HarnessResult<ToolOutput> {
            Ok(ToolOutput {
                value: Value::Object(BTreeMap::from([(
                    "written".to_owned(),
                    Value::String("true".to_owned()),
                )])),
                model_content: "{\"written\":true}".to_owned(),
                presentation: BTreeMap::new(),
            })
        }
    }

    fn bench_registry() -> ToolRegistry {
        // Mirror super::build_harness's registration set plus the write
        // fixture, so the shapes below walk the same registry the loop does.
        let mut registry = ToolRegistry::new();
        registry
            .register(Arc::new(inbharat_harness_core::BoundedEvalTool::default()))
            .unwrap();
        registry
            .register(Arc::new(BenchWriteTool::default()))
            .unwrap();
        registry
    }

    const ANCHOR: &str = "evaluate 12*7 for the owner and record the result";

    fn eval_step(step_id: &str, requires: &str) -> String {
        format!(
            "{{\"step_id\":\"{step_id}\",\"tool_id\":\"math.eval\",\
\"arguments\":{{\"expression\":\"12*7\"}},\"requires\":[{requires}],\
\"declared_effect\":\"none\",\"fill\":[]}}"
        )
    }

    fn bench_shapes() -> Vec<(&'static str, String, CapabilitySet)> {
        let caps_write = CapabilitySet::from_slice(&[
            Capability::Model,
            Capability::Workspace,
            Capability::FileRead,
            Capability::FileWrite,
        ]);
        let caps_read = CapabilitySet::from_slice(&[
            Capability::Model,
            Capability::Workspace,
            Capability::FileRead,
        ]);
        // Two-step: eval then write (no fill) — the common plan shape.
        let mut two = String::from(
            "{\"kind\":\"unoone_plan\",\"schema\":1,\"plan_id\":\"p-2\",\"objective\":\"",
        );
        two.push_str(ANCHOR);
        two.push_str("\",\"steps\":[");
        two.push_str(&eval_step("s1", ""));
        two.push_str(
            ",{\"step_id\":\"s2\",\"tool_id\":\"bench.write\",\"arguments\":{\"path\":\"a\"},\
\"requires\":[\"s1\"],\"declared_effect\":\"write\",\"fill\":[]}]}",
        );
        // Three-step: eval, eval, write in dependency order.
        let mut three = String::from(
            "{\"kind\":\"unoone_plan\",\"schema\":1,\"plan_id\":\"p-3\",\"objective\":\"",
        );
        three.push_str(ANCHOR);
        three.push_str("\",\"steps\":[");
        three.push_str(&eval_step("s1", ""));
        three.push_str(",");
        three.push_str(&eval_step("s2", "\"s1\""));
        three.push_str(
            ",{\"step_id\":\"s3\",\"tool_id\":\"bench.write\",\"arguments\":{\"path\":\"b\"},\
\"requires\":[\"s1\",\"s2\"],\"declared_effect\":\"write\",\"fill\":[]}]}",
        );
        // Malformed: unknown top-level field + non-object arguments + a bad
        // step id — the gate's parse/structure rejection path.
        let malformed = String::from(
            "{\"kind\":\"unoone_plan\",\"schema\":1,\"plan_id\":\"p-bad\",\"verified\":true,\
\"objective\":\"x\",\"steps\":[{\"step_id\":\"S1!\",\"tool_id\":\"math.eval\",\
\"arguments\":\"do it\",\"requires\":[],\"declared_effect\":\"none\",\"fill\":[]}]}",
        );
        // Over-budget: one step past MAX_PLAN_STEPS (16).
        let mut over = String::from(
            "{\"kind\":\"unoone_plan\",\"schema\":1,\"plan_id\":\"p-over\",\"objective\":\"",
        );
        over.push_str(ANCHOR);
        over.push_str("\",\"steps\":[");
        let steps: Vec<String> = (1..=17)
            .map(|index| eval_step(&format!("s{index}"), ""))
            .collect();
        over.push_str(&steps.join(","));
        over.push_str("]}");
        // Invalid-permission: the write step on a run that holds no FileWrite.
        let mut denied = String::from(
            "{\"kind\":\"unoone_plan\",\"schema\":1,\"plan_id\":\"p-denied\",\"objective\":\"",
        );
        denied.push_str(ANCHOR);
        denied.push_str(
            "\",\"steps\":[{\"step_id\":\"s1\",\"tool_id\":\"bench.write\",\
\"arguments\":{\"path\":\"a\"},\"requires\":[],\"declared_effect\":\"write\",\"fill\":[]}]}",
        );
        vec![
            ("two-step valid", two, caps_write.clone()),
            ("three-step valid", three, caps_write),
            ("malformed", malformed, caps_read.clone()),
            ("over-budget (17 steps)", over, caps_read.clone()),
            ("invalid-permission", denied, caps_read),
        ]
    }

    #[test]
    fn plan_validation_overhead_repeated_trials_at_microsecond_resolution() {
        const TRIALS: usize = 500;
        const WARMUP: usize = 20;
        let registry = bench_registry();
        let level = ExecutionLevel::L3;
        println!(
            "plan-overhead: validate_plan({level:?}) CPU-only, {TRIALS} trials per shape \
(20 warmup); zero model inference, zero tool execution, zero I/O"
        );
        for (name, json, caps) in bench_shapes() {
            let parsed = parse_plan_spec(&json);
            // Over-budget refuses at PARSE time (the step-count bound lives
            // in parse_plan_spec, before any review runs) — an honest layer
            // distinction the measurement records as-is.
            let should_parse = matches!(
                name,
                "two-step valid" | "three-step valid" | "invalid-permission"
            );
            assert!(
                parsed.is_ok() == should_parse,
                "bench shape {name} must parse as expected: {parsed:?}"
            );
            let budget = BudgetLimits::for_level(level);
            // Warmup both arms so allocator/caches settle.
            for _ in 0..WARMUP {
                if let Ok(plan) = &parsed {
                    let _review = validate_plan(plan, &registry, level, &caps, &budget, ANCHOR);
                } else {
                    let _ = parse_plan_spec(&json);
                }
            }
            let mut samples: Vec<u32> = Vec::with_capacity(TRIALS);
            for _ in 0..TRIALS {
                let started = Instant::now();
                if let Ok(plan) = &parsed {
                    let review = validate_plan(plan, &registry, level, &caps, &budget, ANCHOR);
                    if name == "two-step valid" || name == "three-step valid" {
                        assert!(
                            review.is_approved(),
                            "{name} must approve: {}",
                            review.reason
                        );
                    } else {
                        assert!(
                            !review.is_approved(),
                            "{name} must refuse (gate honesty holds while measuring)"
                        );
                    }
                } else {
                    let _ = parse_plan_spec(&json);
                }
                samples.push(started.elapsed().as_micros() as u32);
            }
            samples.sort_unstable();
            let min = samples[0];
            let max = samples[samples.len() - 1];
            let median = samples[TRIALS / 2];
            let p95 = samples[(TRIALS * 95) / 100];
            let mean =
                samples.iter().map(|value| u64::from(*value)).sum::<u64>() / samples.len() as u64;
            println!(
                "plan-overhead {name}: min {min} µs · median {median} µs · mean {mean} µs · \
p95 {p95} µs · max {max} µs ({} refused? {})",
                samples.len(),
                review_flag(&name),
            );
        }
    }

    fn review_flag(name: &str) -> &'static str {
        match name {
            "two-step valid" | "three-step valid" => "approved",
            _ => "refused (expected)",
        }
    }
}

// ---------------------------------------------------------------------------
// Stage-5.2 deterministic near-miss plan repair (2026-11-20): the REAL run
// loop accepts a near-miss plan reply exactly once, with no corrective
// re-roll consumed and nothing extra executed — and a genuinely broken
// reply still ends honestly with nothing dispatched.
// ---------------------------------------------------------------------------

#[test]
fn gate_repairs_a_single_quoted_plan_and_executes_without_a_reroll() -> HarnessResult<()> {
    // The whole plan JSON arrives in single quotes (a witnessed live
    // failure). The deterministic repair re-quotes it; the scripted model
    // has EXACTLY the steps of a clean run — no corrective round exists.
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(format!(
            "```unoone-plan\n{{'kind':'unoone_plan','schema':1,\
'plan_id':'p-quoted','objective':'{ANCHOR}','steps':[\
{{'step_id':'s1','tool_id':'math.eval','arguments':{{'expression':'12*7'}},\
'requires':[],'declared_effect':'none','fill':[]}}]}}\n```"
        )),
        MockStep::ToolCall {
            call_id: "call-1".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("84.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "84.");
    assert_eq!(real_results(&session), 1, "the repaired plan executed once");
    Ok(())
}

#[test]
fn gate_repairs_a_fenceless_self_identifying_plan_and_executes() -> HarnessResult<()> {
    // A fully valid plan object with NO fence (also witnessed live). The
    // reply body opens with the kind binding, so the harness may lift it —
    // and the owner surface names exactly that repair.
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(format!(
            "{{\"kind\":\"unoone_plan\",\"schema\":1,\"plan_id\":\"p-bare\",\
\"objective\":\"{ANCHOR}\",\"steps\":[{{\"step_id\":\"s1\",\
\"tool_id\":\"math.eval\",\"arguments\":{{\"expression\":\"12*7\"}},\
\"requires\":[],\"declared_effect\":\"none\",\"fill\":[]}}]}}"
        )),
        MockStep::ToolCall {
            call_id: "call-1".to_owned(),
            tool_id: "math.eval".to_owned(),
            arguments: r#"{"expression":"12*7"}"#.to_owned(),
        },
        MockStep::Text("84.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "84.");
    assert_eq!(real_results(&session), 1);
    Ok(())
}

#[test]
fn gate_refuses_a_truncated_plan_honestly_with_nothing_executed() -> HarnessResult<()> {
    // A reply that dies mid-string is NOT repairable: the run ends with
    // the honest receipt, and the receipt never claims a repair it did
    // not make.
    let model = Arc::new(MockModelProvider::new([
        MockStep::Text(
            "```unoone-plan\n{\"kind\":\"unoone_plan\",\"schema\":1,\"plan\
_id\":\"p-cut\",\"objective\":\"evaluate 12"
                .to_owned(),
        ),
        MockStep::Text("I could not produce the plan.".to_owned()),
        MockStep::Text("Still no plan available.".to_owned()),
    ]));
    let harness = build_harness(model)?;
    let (outcome, session) = harness.run(
        "any prompt text",
        &gate_options(Some(ANCHOR.to_owned())),
        &CancellationToken::new(),
    )?;
    assert!(outcome.output.contains("PLAN GATE"), "{}", outcome.output);
    assert!(
        outcome.output.contains("no step was dispatched"),
        "{}",
        outcome.output
    );
    assert!(
        !outcome.output.contains("deterministic repair attempted"),
        "the receipt must not claim a repair it did not make: {}",
        outcome.output
    );
    assert_eq!(real_results(&session), 0);
    Ok(())
}
