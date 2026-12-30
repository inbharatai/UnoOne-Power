mod common;

use common::{AllowPermission, ConfirmYes, GrantSandbox, TempDir};
use inbharat_harness_core::error::{ErrorCode, Failure, FailureClass, HarnessResult};
use inbharat_harness_core::providers::{
    CanonicalVerificationProvider, Capability, CapabilitySet, EnforcementQuality,
    MockModelProvider, MockStep, ModelRole, VerificationProvider,
};
use inbharat_harness_core::routing::{
    EscalationCause, ExecutionLevel, RoutePolicy, RouteRequest, Router,
};
use inbharat_harness_core::runtime::{HarnessBuilder, RunOptions, TrajectoryMode};
use inbharat_harness_core::{
    CancellationToken, EventData, LocalExecutionBroker, RootedFs, Session, Value,
};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn routes_all_four_levels_deterministically() -> HarnessResult<()> {
    let router = Router;
    let cases = [
        ("hello", ExecutionLevel::L0),
        ("read file README.md", ExecutionLevel::L1),
        ("research and compare these two formats", ExecutionLevel::L2),
        (
            "build a complete website in the workspace and test it",
            ExecutionLevel::L3,
        ),
    ];
    for (prompt, expected) in cases {
        let decision = router.route(&RouteRequest::new(prompt), RoutePolicy::default())?;
        assert_eq!(decision.level, expected);
    }
    Ok(())
}

#[test]
fn escalation_is_monotonic_and_one_level_only() -> HarnessResult<()> {
    let router = Router;
    let l0 = router.route(&RouteRequest::new("hello"), RoutePolicy::default())?;
    let l1 = router.escalate(
        &l0,
        EscalationCause::NeedsSingleAction,
        RoutePolicy::default(),
    )?;
    assert_eq!(l1.level, ExecutionLevel::L1);
    assert!(
        router
            .escalate(&l0, EscalationCause::NeedsWorkspace, RoutePolicy::default())
            .is_err()
    );
    Ok(())
}

#[test]
fn mock_model_selects_visible_read_tool_then_completes() -> HarnessResult<()> {
    let temp = TempDir::new("tool-loop")?;
    fs::write(temp.path().join("note.txt"), "bounded content").map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.write", error.to_string())
    })?;
    let filesystem = RootedFs::new(temp.path())?;
    let execution = Arc::new(LocalExecutionBroker::new(filesystem, Vec::<String>::new()));
    let capabilities = CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]);
    let harness = HarnessBuilder::new(execution)?
        .register_model(Arc::new(MockModelProvider::new([
            MockStep::ToolCall {
                call_id: "call-1".to_owned(),
                tool_id: "fs.read".to_owned(),
                arguments: "{\"path\":\"note.txt\"}".to_owned(),
            },
            MockStep::Text("verified bounded content".to_owned()),
        ])))?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(CanonicalVerificationProvider))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L2),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities,
        native_tool_calls_only: true,
        trajectory: TrajectoryMode::Diagnostic,
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run(
        "use the tools to inspect the note",
        &options,
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "verified bounded content");
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(outcome.steps, 2);
    assert!(session.replay()?.balanced);
    Ok(())
}

// Malformed tool-call-JSON repair (2026-11-17, live-caught): one unterminated
// JSON argument string used to kill the WHOLE run. Now the unparseable call
// is declined honestly (recorded with its raw unparsed arguments, a
// synthesized not-executed result, and a failed verification) and the same
// loop turn continues — the model re-emits and the run completes.
#[test]
fn malformed_tool_arguments_get_an_honest_repair_and_the_run_survives() -> HarnessResult<()> {
    let temp = TempDir::new("json-repair")?;
    fs::write(temp.path().join("note.txt"), "bounded content").map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.write", error.to_string())
    })?;
    let filesystem = RootedFs::new(temp.path())?;
    let execution = Arc::new(LocalExecutionBroker::new(filesystem, Vec::<String>::new()));
    let capabilities = CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]);
    let harness = HarnessBuilder::new(execution)?
        .register_model(Arc::new(MockModelProvider::new([
            MockStep::ToolCall {
                call_id: "call-bad".to_owned(),
                tool_id: "fs.read".to_owned(),
                arguments: "{\"path\":\"note.txt\"".to_owned(),
            },
            MockStep::ToolCall {
                call_id: "call-good".to_owned(),
                tool_id: "fs.read".to_owned(),
                arguments: "{\"path\":\"note.txt\"}".to_owned(),
            },
            MockStep::Text("recovered with a second, valid call".to_owned()),
        ])))?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(CanonicalVerificationProvider))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L2),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities,
        trajectory: TrajectoryMode::Diagnostic,
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run(
        "use the tools to inspect the note",
        &options,
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "recovered with a second, valid call");
    // Only the re-emitted call executed — the malformed one never ran.
    assert_eq!(outcome.tool_calls, 1);
    assert!(session.replay()?.balanced);
    Ok(())
}

// Codex RespondToModel channel (2026-11-21, integration-audit port to
// openai/codex @ bb5b9c6): a dispatch failure the MODEL can fix returns in
// the tool transcript WITH plain-text corrective guidance — the failure
// string alone stops being the whole message. The session receipt keeps the
// honest failure; the teaching rides only on the model-facing transcript,
// and policy refusals are taught to NOT be retried.
#[test]
fn failed_dispatch_teaches_the_correction_in_the_model_transcript() -> HarnessResult<()> {
    let temp = TempDir::new("tool-teach")?;
    fs::write(temp.path().join("note.txt"), "bounded content").map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.write", error.to_string())
    })?;
    let filesystem = RootedFs::new(temp.path())?;
    let execution = Arc::new(LocalExecutionBroker::new(filesystem, Vec::<String>::new()));
    let capabilities = CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]);
    let mock = Arc::new(MockModelProvider::new([
        // Valid JSON, schema-invalid arguments: reaches ToolDispatch::execute
        // and fails validation (the JSON-repair seam stays out of this test).
        MockStep::ToolCall {
            call_id: "call-shape".to_owned(),
            tool_id: "fs.read".to_owned(),
            arguments: r#"{"path":"note.txt","unexpected_key":1}"#.to_owned(),
        },
        MockStep::ToolCall {
            call_id: "call-good".to_owned(),
            tool_id: "fs.read".to_owned(),
            arguments: r#"{"path":"note.txt"}"#.to_owned(),
        },
        MockStep::Text("corrected after the teaching receipt".to_owned()),
    ]));
    let harness = HarnessBuilder::new(execution)?
        .register_model(mock.clone())?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(CanonicalVerificationProvider))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L2),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities,
        trajectory: TrajectoryMode::Diagnostic,
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run(
        "use the tools to inspect the note",
        &options,
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "corrected after the teaching receipt");
    // The failed call is in the session as the honest failure receipt.
    assert!(
        session.events().iter().any(
            |event| matches!(&event.data, EventData::ToolResult { output, .. }
                if output.to_canonical_json().contains("invalid_input"))
        ),
        "the honest failure receipt is recorded"
    );
    // AND the model saw the corrective teaching on its next request.
    assert!(
        mock.requests()
            .iter()
            .flat_map(|request| request.messages.iter())
            .any(|message| message.role == ModelRole::Tool
                && message.content.contains("Re-emit the SAME call")
                && message.content.contains("invalid_input")),
        "the tool transcript carries the RespondToModel teaching"
    );
    Ok(())
}

// The repair budget is bounded (TOOL_JSON_REPAIR_LIMIT): past it, the
// malformed arguments fail the run closed exactly as before — honesty
// without an unbounded re-emit loop.
#[test]
fn malformed_tool_arguments_beyond_the_repair_budget_fail_closed() -> HarnessResult<()> {
    let temp = TempDir::new("json-repair-exhausted")?;
    let filesystem = RootedFs::new(temp.path())?;
    let execution = Arc::new(LocalExecutionBroker::new(filesystem, Vec::<String>::new()));
    let capabilities = CapabilitySet::from_slice(&[Capability::Model]);
    let broken = MockStep::ToolCall {
        call_id: "call-bad".to_owned(),
        tool_id: "fs.read".to_owned(),
        arguments: "{\"path\":\"note.txt\"".to_owned(),
    };
    let harness = HarnessBuilder::new(execution)?
        .register_model(Arc::new(MockModelProvider::new([
            broken.clone(),
            broken.clone(),
            broken.clone(),
            broken,
        ])))?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(CanonicalVerificationProvider))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L2),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities,
        trajectory: TrajectoryMode::Diagnostic,
        ..RunOptions::default()
    };
    let failure = harness
        .run(
            "use the tools to inspect the note",
            &options,
            &CancellationToken::new(),
        )
        .err()
        .ok_or_else(|| Failure::invalid("test.json_repair", "run succeeded past the budget"))?;
    assert!(
        failure.code == ErrorCode::InvalidInput
            && failure.to_string().contains("invalid JSON arguments"),
        "expected the honest invalid-arguments failure, got: {failure} (code={:?}, op={:?}, details={:?})",
        failure.code,
        failure.operation,
        failure.details
    );
    Ok(())
}

#[test]
fn l1_executes_exactly_one_action() -> HarnessResult<()> {
    let temp = TempDir::new("l1")?;
    fs::write(temp.path().join("one.txt"), "one").map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.write", error.to_string())
    })?;
    let harness = HarnessBuilder::local(temp.path())?.build();
    let options = RunOptions::default();
    let (outcome, _session) =
        harness.run("read file one.txt", &options, &CancellationToken::new())?;
    assert_eq!(outcome.decision.level, ExecutionLevel::L1);
    assert_eq!(outcome.tool_calls, 1);
    assert_eq!(outcome.steps, 1);
    // 2026-10-20: L1 returns the tool's honest model-facing content, which
    // for fs.read carries the "complete file" disclosure header above the
    // body (the stale raw-body expectation predated that header).
    assert_eq!(
        outcome.output,
        "one.txt — 3 bytes, 3 chars (complete file):\none"
    );
    Ok(())
}

struct RetryGoalVerifier {
    calls: AtomicUsize,
}

/// Prose tool-call salvage end-to-end (2026-10-20, owner-report): the model
/// pastes its next tool call as JSON prose and claims completion; the loop
/// must EXECUTE the intended call for real and continue instead of ending
/// the run with the false "done" prose.
#[test]
fn prose_tool_call_salvage_executes_for_real() -> HarnessResult<()> {
    let temp = TempDir::new("prose-salvage")?;
    fs::write(temp.path().join("one.txt"), "one").map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.write", error.to_string())
    })?;
    let harness = HarnessBuilder::local(temp.path())?
        .register_model(Arc::new(MockModelProvider::new([
            MockStep::Text(
                "I will do that now {\"tool\":\"fs.read\",\"arguments\":{\"path\":\"one.txt\"}} done!"
                    .to_owned(),
            ),
            MockStep::Text("final honest answer".to_owned()),
        ])))?
        .confirmation_provider(Arc::new(ConfirmYes))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L3),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities: CapabilitySet::all_local(),
        ..RunOptions::default()
    };
    let (outcome, _session) = harness.run("read one.txt", &options, &CancellationToken::new())?;
    assert_eq!(outcome.tool_calls, 1, "salvaged prose call ran for real");
    assert_eq!(outcome.output, "final honest answer");
    Ok(())
}

/// Cloud adapters accept only protocol-native calls. Tool-shaped text stays
/// visible as ordinary model output and never reaches local dispatch.
#[test]
fn native_tool_calls_only_never_dispatches_tool_shaped_prose() -> HarnessResult<()> {
    let temp = TempDir::new("native-tool-calls-only")?;
    fs::write(temp.path().join("one.txt"), "must not be read").map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.write", error.to_string())
    })?;
    let filesystem = RootedFs::new(temp.path())?;
    let execution = Arc::new(LocalExecutionBroker::new(filesystem, Vec::<String>::new()));
    let capabilities = CapabilitySet::all_local();
    let harness = HarnessBuilder::new(execution)?
        .register_model(Arc::new(MockModelProvider::new([
            MockStep::Text(
                "{\"tool\":\"fs.read\",\"arguments\":{\"path\":\"one.txt\"}}".to_owned(),
            ),
        ])))?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L3),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities,
        native_tool_calls_only: true,
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run("read one.txt", &options, &CancellationToken::new())?;
    assert_eq!(outcome.tool_calls, 0);
    assert!(outcome.output.contains("fs.read"));
    assert!(!session.events().iter().any(|event| matches!(
        &event.data,
        EventData::ToolCall { .. } | EventData::ToolResult { .. }
    )));
    Ok(())
}

impl VerificationProvider for RetryGoalVerifier {
    fn verify(&self, tool_id: &str, _arguments: &Value, _output: &Value) -> HarnessResult<()> {
        if tool_id == "goal.complete" && self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(Failure::new(
                ErrorCode::VerificationFailed,
                FailureClass::Execution,
                "goal.verify",
                "first goal round is incomplete",
            )
            .retryable(None));
        }
        Ok(())
    }
}

#[test]
fn l3_goal_loop_continues_after_retryable_verification_failure() -> HarnessResult<()> {
    let temp = TempDir::new("l3-rounds")?;
    let harness = HarnessBuilder::local(temp.path())?
        .register_model(Arc::new(MockModelProvider::new([
            MockStep::Text("draft".to_owned()),
            MockStep::Text("verified final".to_owned()),
        ])))?
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(RetryGoalVerifier {
            calls: AtomicUsize::new(0),
        }))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L3),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities: CapabilitySet::from_slice(&[Capability::Model, Capability::Workspace]),
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run(
        "build a complete verified workspace result",
        &options,
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "verified final");
    assert_eq!(outcome.steps, 2);
    assert_eq!(harness.metrics().snapshot().recoveries, 1);
    assert!(
        session
            .events()
            .iter()
            .any(|event| matches!(event.data, EventData::ApprovalAsked { .. }))
    );
    assert!(session.replay()?.balanced);
    Ok(())
}

struct WebsiteVerifier {
    root: PathBuf,
}

impl VerificationProvider for WebsiteVerifier {
    fn verify(&self, tool_id: &str, _arguments: &Value, _output: &Value) -> HarnessResult<()> {
        if tool_id != "goal.complete" {
            return Ok(());
        }
        let html = fs::read_to_string(self.root.join("index.html")).map_err(|error| {
            Failure::new(
                ErrorCode::VerificationFailed,
                FailureClass::Execution,
                "website.verify",
                error.to_string(),
            )
        })?;
        let css = fs::read_to_string(self.root.join("style.css")).map_err(|error| {
            Failure::new(
                ErrorCode::VerificationFailed,
                FailureClass::Execution,
                "website.verify",
                error.to_string(),
            )
        })?;
        if !html.contains("viewport")
            || !html.contains("style.css")
            || !css.contains("@media")
            || !css.contains("display:grid")
        {
            return Err(Failure::new(
                ErrorCode::VerificationFailed,
                FailureClass::Execution,
                "website.verify",
                "generated website did not satisfy responsive build checks",
            ));
        }
        Ok(())
    }
}

#[test]
fn l3_website_creation_uses_scoped_tools_and_verifies_output() -> HarnessResult<()> {
    let temp = TempDir::new("l3-website")?;
    let execution = Arc::new(LocalExecutionBroker::new(
        RootedFs::new(temp.path())?,
        Vec::<String>::new(),
    ));
    let capabilities = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::Workspace,
        Capability::FileWrite,
    ]);
    let harness = HarnessBuilder::new(execution)?
        .register_model(Arc::new(MockModelProvider::new([
            MockStep::ToolCall {
                call_id: "write-index".to_owned(),
                tool_id: "fs.write".to_owned(),
                arguments: r#"{"path":"index.html","content":"<!doctype html><html><head><meta name='viewport' content='width=device-width,initial-scale=1'><link rel='stylesheet' href='style.css'></head><body><main>InBharat</main></body></html>"}"#.to_owned(),
            },
            MockStep::ToolCall {
                call_id: "write-style".to_owned(),
                tool_id: "fs.write".to_owned(),
                arguments: r#"{"path":"style.css","content":"main{display:grid}@media(max-width:600px){main{display:block}}"}"#.to_owned(),
            },
            MockStep::Text("responsive website created and verified".to_owned()),
        ])))?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(WebsiteVerifier {
            root: temp.path().to_path_buf(),
        }))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L3),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities,
        trajectory: TrajectoryMode::Diagnostic,
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run(
        "create a responsive website in the controlled workspace and verify it",
        &options,
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.output, "responsive website created and verified");
    assert_eq!(outcome.tool_calls, 2);
    assert_eq!(outcome.steps, 3);
    assert!(temp.path().join("index.html").is_file());
    assert!(temp.path().join("style.css").is_file());
    assert!(session.replay()?.balanced);
    Ok(())
}

#[test]
fn repeated_l1_turns_keep_unique_correlations() -> HarnessResult<()> {
    let temp = TempDir::new("l1-repeated")?;
    fs::write(temp.path().join("one.txt"), "one").map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.write", error.to_string())
    })?;
    let harness = HarnessBuilder::local(temp.path())?.build();
    let mut session = Session::in_memory()?;
    for _turn in 0..2 {
        harness.run_in_session(
            &mut session,
            "read file one.txt",
            &RunOptions::default(),
            &CancellationToken::new(),
        )?;
    }
    assert!(session.replay()?.balanced);
    Ok(())
}

#[test]
fn mutating_l1_action_has_exactly_one_audited_confirmation() -> HarnessResult<()> {
    let temp = TempDir::new("l1-confirm")?;
    let execution = Arc::new(LocalExecutionBroker::new(
        RootedFs::new(temp.path())?,
        Vec::<String>::new(),
    ));
    let capabilities = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::FileRead,
        Capability::FileWrite,
    ]);
    let harness = HarnessBuilder::new(execution)?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        capabilities,
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run(
        "write file confirmed.txt approved",
        &options,
        &CancellationToken::new(),
    )?;
    assert_eq!(outcome.tool_calls, 1);
    let written = fs::read_to_string(temp.path().join("confirmed.txt"))
        .map_err(|error| inbharat_harness_core::Failure::invalid("test.read", error.to_string()))?;
    assert_eq!(written, "approved");
    let asked = session
        .events()
        .iter()
        .filter(|event| matches!(event.data, EventData::ApprovalAsked { .. }))
        .count();
    let decided = session
        .events()
        .iter()
        .filter(|event| matches!(event.data, EventData::ApprovalDecided { .. }))
        .count();
    assert_eq!(asked, 1);
    assert_eq!(decided, 1);
    assert!(session.replay()?.balanced);
    Ok(())
}

#[test]
fn unavailable_confirmation_fails_closed_and_is_audited() -> HarnessResult<()> {
    let temp = TempDir::new("l1-no-confirm")?;
    let execution = Arc::new(LocalExecutionBroker::new(
        RootedFs::new(temp.path())?,
        Vec::<String>::new(),
    ));
    let capabilities = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::FileRead,
        Capability::FileWrite,
    ]);
    let harness = HarnessBuilder::new(execution)?
        .permission_provider(Arc::new(AllowPermission))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        capabilities,
        ..RunOptions::default()
    };
    let mut session = Session::in_memory()?;
    let result = harness.run_in_session(
        &mut session,
        "write file denied.txt blocked",
        &options,
        &CancellationToken::new(),
    );
    assert!(result.is_err());
    assert!(!temp.path().join("denied.txt").exists());
    assert!(session.events().iter().any(|event| matches!(
        &event.data,
        EventData::ApprovalDecided { outcome, .. } if outcome == "unavailable"
    )));
    assert!(session.replay()?.balanced);
    Ok(())
}

struct PassAllVerification;

impl VerificationProvider for PassAllVerification {
    fn verify(&self, _tool_id: &str, _arguments: &Value, _output: &Value) -> HarnessResult<()> {
        Ok(())
    }
}

/// Defect #22 regression (live-caught 2026-09-12): the desktop long-coding
/// acceptance died because the 12B model emitted an absolute Windows path for
/// a workspace file — `lexical_join` rejected EVERY absolute path, and the
/// single failed tool call aborted the entire L3 run, silently degrading the
/// chat to the read-only legacy agent. Both halves must now hold in one
/// end-to-end run: absolute in-root paths are rebased and written; a genuinely
/// escaping path fails that ONE call only, is reported to the model as the
/// tool's result, and the run continues to completion on the next turn.
#[test]
fn l3_absolute_in_root_write_succeeds_and_escape_fails_one_call_only() -> HarnessResult<()> {
    let temp = TempDir::new("l3-defect22")?;
    fs::create_dir_all(temp.path().join("nested")).map_err(|error| {
        inbharat_harness_core::Failure::invalid("test.mkdir", error.to_string())
    })?;
    let execution = Arc::new(LocalExecutionBroker::new(
        RootedFs::new(temp.path())?,
        Vec::<String>::new(),
    ));
    let capabilities = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::Workspace,
        Capability::FileWrite,
    ]);
    let absolute_inside = temp.path().join("nested").join("abs.txt");
    let absolute_inside_json = absolute_inside.to_string_lossy().replace('\\', "/");
    let absolute_escape = temp.path().join("..").join("defect22-escape.txt");
    let absolute_escape_json = absolute_escape.to_string_lossy().replace('\\', "/");
    let harness = HarnessBuilder::new(execution)?
        .register_model(Arc::new(MockModelProvider::new([
            MockStep::ToolCall {
                call_id: "write-absolute-inside".to_owned(),
                tool_id: "fs.write".to_owned(),
                arguments: format!(
                    r#"{{"path":"{absolute_inside_json}","content":"absolute path rebased"}}"#
                ),
            },
            MockStep::ToolCall {
                call_id: "write-escape".to_owned(),
                tool_id: "fs.write".to_owned(),
                arguments: format!(
                    r#"{{"path":"{absolute_escape_json}","content":"must never land"}}"#
                ),
            },
            MockStep::ToolCall {
                call_id: "write-fixed".to_owned(),
                tool_id: "fs.write".to_owned(),
                arguments: r#"{"path":"fixed.txt","content":"recovered"}"#.to_owned(),
            },
            MockStep::Text("recovered after correcting the path".to_owned()),
        ])))?
        .permission_provider(Arc::new(AllowPermission))
        .confirmation_provider(Arc::new(ConfirmYes))
        .verification_provider(Arc::new(PassAllVerification))
        .sandbox_provider(Arc::new(GrantSandbox {
            granted: capabilities.clone(),
            quality: EnforcementQuality::InProcessFence,
        }))
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L3),
        provider: "mock".to_owned(),
        model: "mock-v1".to_owned(),
        capabilities,
        trajectory: TrajectoryMode::Diagnostic,
        ..RunOptions::default()
    };
    let (outcome, session) = harness.run(
        "build the files in the workspace, one call at a time",
        &options,
        &CancellationToken::new(),
    )?;

    // The run completed with the model's final text — it did NOT abort on the
    // failed middle call.
    assert_eq!(outcome.output, "recovered after correcting the path");
    assert!(outcome.tool_calls >= 2);

    // Fix A end-to-end: the absolute in-root path was rebased and written.
    assert_eq!(
        fs::read_to_string(temp.path().join("nested").join("abs.txt")).map_err(|error| {
            inbharat_harness_core::Failure::invalid("test.read", error.to_string())
        })?,
        "absolute path rebased"
    );

    // Fix B end-to-end: the escaping call failed, wrote nothing outside the
    // root, and the run went on to write the corrected file.
    assert!(!absolute_escape.exists());
    assert_eq!(
        fs::read_to_string(temp.path().join("fixed.txt")).map_err(|error| {
            inbharat_harness_core::Failure::invalid("test.read", error.to_string())
        })?,
        "recovered"
    );

    // The failed call is audited as a failed verification (per-call failure),
    // not as a run-level abort.
    assert!(session.events().iter().any(|event| matches!(
        &event.data,
        EventData::Verification { passed, .. } if !*passed
    )));
    assert!(session.replay()?.balanced);
    Ok(())
}
