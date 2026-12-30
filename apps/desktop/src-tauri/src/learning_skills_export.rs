//! A two-card host workflow. No model is registered. The first card covers
//! only fixed Google reads; the second covers exact bytes and file readback.
use super::*;
use crate::learning_skills::runtime09::export_plan;
use inbharat_harness_core::{
    plan::{self, PlanGate, PlanScanOutcome, PlanSpec, PlanStepSpec},
    EventData, RunOutcome, Session, ToolRegistry,
};
const HOLD:&str="Skill export stopped. No verified completion. Check the destination before retrying; an earlier effect may have landed.";

// Counts only, never provider strings. Reject disconnected, truncated,
// paginated and malformed responses instead of reporting misleading totals.
fn count(id: &str, text: &str) -> Option<usize> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if v.get("error").is_some() || v.get("nextPageToken").is_some() {
        return None;
    }
    let (key, max) = match id {
        "mail.labels" => ("labels", 1000),
        "calendar.list" if v["kind"] == "calendar#calendarList" => ("items", 50),
        "calendar.events" if v["kind"] == "calendar#events" => ("items", 50),
        _ => return None,
    };
    let rows = v[key].as_array()?;
    let mut seen = std::collections::BTreeSet::new();
    if rows.len() > max
        || !rows.iter().all(|r| {
            r["id"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && seen.insert(s))
        })
    {
        return None;
    }
    Some(rows.len())
}

type Current = Arc<dyn Fn() -> bool + Send + Sync>;
// The desktop pending map is indexed by conversation + digest. Scope the
// decision digest to this invocation too, even for identical requests. The
// observer still sees the original stable canonical for crash recovery.
type Tickets = Arc<Mutex<BTreeMap<String, String>>>;
fn consume(tickets: &Tickets, id: &str, args: &ToolArguments) -> bool {
    tickets
        .lock()
        .ok()
        .and_then(|mut t| t.remove(id))
        .is_some_and(|approved| approved == Value::Object(args.clone()).to_canonical_json())
}
struct FreshApproval {
    tickets: Tickets,
    host: crate::plan_approval::OwnerApprovalHook,
    current: Current,
    root: PathBuf,
}
impl plan::PlanApprovalHook for FreshApproval {
    fn request_owner_approval(&self, request: &plan::PlanApprovalRequest) -> Result<(), String> {
        if !(self.current)() {
            return Err(HOLD.into());
        }
        let mut scoped = request.clone();
        scoped.anchor = format!(
            "Workspace {} (a write may replace an existing file). {}",
            self.root.display(),
            request.anchor
        );
        scoped.plan_canonical =
            serde_json::to_string(&(&self.host.run_id, &scoped.anchor, &request.plan_canonical))
                .map_err(|_| HOLD)?;
        plan::PlanApprovalHook::request_owner_approval(&self.host, &scoped)?;
        if !(self.current)() {
            return Err(HOLD.into());
        }
        let mut tickets = self.tickets.lock().map_err(|_| HOLD)?;
        if !tickets.is_empty()
            || scoped.steps.iter().any(|step| {
                step.content_slot.is_some()
                    || tickets
                        .insert(step.tool_id.clone(), step.arguments_canonical.clone())
                        .is_some()
            })
        {
            tickets.clear();
            return Err(HOLD.into());
        }
        Ok(())
    }
}
type Attempts = Arc<std::sync::atomic::AtomicU32>;
struct Checked(Arc<dyn Tool>, Current, Option<Tickets>, Attempts);
impl Tool for Checked {
    fn manifest(&self) -> &ToolManifest {
        self.0.manifest()
    }
    fn validate_arguments(&self, a: &ToolArguments) -> HarnessResult<()> {
        self.0.validate_arguments(a)
    }
    fn execute(&self, a: &ToolArguments, c: &ToolContext<'_>) -> HarnessResult<ToolOutput> {
        let _commit = crate::session_commit::post_run(|| (self.1)())
            .ok_or_else(|| Failure::invalid("skill.export", HOLD))?;
        c.cancel.check("skill.export")?;
        if self
            .2
            .as_ref()
            .is_some_and(|t| !consume(t, &self.manifest().id, a))
        {
            return Err(Failure::invalid("skill.approval", HOLD));
        }
        if self.2.is_some() {
            self.3.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.0.execute(a, c)
    }
}

fn read_spec(raw: &str, sources: &[(&str, &str)]) -> PlanSpec {
    let start = chrono::Utc::now();
    let end = start + chrono::Duration::days(7);
    let objective=format!("Read Google data locally for counts (events: primary, next 7 days). Separate file approval required. {raw}");
    PlanSpec {
        kind: "unoone_plan".into(),
        schema: 1,
        plan_id: "skill-counts-v1".into(),
        objective,
        steps: sources
            .iter()
            .map(|(key, tool)| PlanStepSpec {
                step_id: (*key).into(),
                tool_id: (*tool).into(),
                arguments: Value::Object(if *tool == "calendar.events" {
                    BTreeMap::from([
                        ("calendar".into(), Value::String("primary".into())),
                        ("start".into(), Value::String(start.to_rfc3339())),
                        ("end".into(), Value::String(end.to_rfc3339())),
                    ])
                } else {
                    BTreeMap::new()
                }),
                requires: vec![],
                declared_effect: "read".into(),
                fill: vec![],
                content_slot: None,
            })
            .collect(),
    }
}

// A preflight must never create a workspace, request additional grants or
// silently fall back from a missing user grant to another destination.
fn export_folders() -> Option<GrantedFolders> {
    let path = if read_grants_file().workspace.is_some() {
        granted_workspace_root()?
    } else {
        default_workspace_path().ok()?
    };
    if !path.is_dir() {
        return None;
    }
    let root = RootedFs::new(path)
        .ok()?
        .with_limits(2 * 1024 * 1024, 4 * 1024 * 1024);
    GrantedFolders::new(vec![root]).ok()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    app: tauri::AppHandle,
    vault: Arc<Mutex<Option<Vault>>>,
    owner: String,
    raw: String,
    conversation: String,
    run: u64,
    cancel: CancellationToken,
    epoch: u64,
    revision: Option<u64>,
    lease: crate::desktop_process::ProcessLease,
    attempts: Attempts,
) -> Result<(RunOutcome, &'static str), String> {
    let started = std::time::Instant::now();
    let usage="Use verified count rules in order, e.g. Export skills: Mailbox + Week | labels + events -> report.txt";
    let initial = Arc::new(
        vault
            .lock()
            .ok()
            .and_then(|g| export_plan(g.as_ref()?, &owner, &raw))
            .ok_or(usage)?,
    );
    let folders = export_folders().ok_or("Choose an existing workspace before exporting.")?;
    let current: Current = {
        let (app, vault, owner, raw, cancel, initial, root) = (
            app.clone(),
            vault.clone(),
            owner.clone(),
            raw.clone(),
            cancel.clone(),
            initial.clone(),
            folders.primary().root().to_path_buf(),
        );
        Arc::new(move || {
            !cancel.is_cancelled()
                && plan_gate_enabled()
                && deterministic_consult_enabled()
                && app
                    .state::<DesktopVaultState>()
                    .lock_epoch
                    .load(std::sync::atomic::Ordering::SeqCst)
                    == epoch
                && crate::smartbridge_store::settings(
                    &vault,
                    crate::smartbridge_store::Request::View,
                )
                .is_ok_and(|v| {
                    v.mode == crate::smartbridge_store::Mode::Local
                        && v.vault_id == owner
                        && Some(v.revision) == revision
                })
                && export_folders().is_some_and(|g| g.primary().root() == root.as_path())
                && vault
                    .lock()
                    .ok()
                    .and_then(|g| export_plan(g.as_ref()?, &owner, &raw))
                    .as_ref()
                    == Some(initial.as_ref())
        })
    };
    if !current() {
        return Err(HOLD.into());
    }
    let tickets: Tickets = Arc::new(Mutex::new(BTreeMap::new()));
    let nonce = uuid::Uuid::new_v4();
    let approval = |phase: &str| {
        Arc::new(FreshApproval {
            tickets: tickets.clone(),
            root: folders.primary().root().to_path_buf(),
            current: current.clone(),
            host: crate::plan_approval::OwnerApprovalHook {
                app: app.clone(),
                conversation_id: conversation.clone(),
                run_id: format!("{nonce}-{run}-{phase}"),
                cancel: cancel.clone(),
                vault: vault.clone(),
                vault_root: initial.root().to_path_buf(),
            },
        })
    };
    let caps = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::Workspace,
        Capability::Network,
        Capability::FileRead,
        Capability::FileWrite,
    ]);
    let broker = GrantedFolderBroker::with_process_lease(
        folders.clone(),
        std::iter::empty::<String>(),
        lease,
    );
    let trail: SharedAgentTrail = Arc::new(Mutex::new(vec![]));
    let mut builder = HarnessBuilder::embedded(Arc::new(broker))
        .map_err(|_| HOLD)?
        .permission_provider(Arc::new(FullAccessPermission))
        .sandbox_provider(Arc::new(DesktopSandbox {
            public_search: false,
            granted: caps.clone(),
            trusted_process: false,
        }))
        .confirmation_provider(Arc::new(StaticConfirmationProvider {
            outcome: ConfirmationOutcome::AllowedOnce,
        }))
        .verification_provider(Arc::new(
            DesktopReadbackVerifier::new(folders.clone())
                .with_verity_sinks(Some(vault.clone()), Some(trail.clone())),
        ));
    let mut registry = ToolRegistry::new();
    for tool in crate::provider_tools::provider_read_tools(vault.clone()) {
        if initial
            .sources
            .iter()
            .any(|(_, id)| tool.manifest().id == *id)
        {
            let checked = Arc::new(Checked(
                tool,
                current.clone(),
                Some(tickets.clone()),
                attempts.clone(),
            ));
            registry.register(checked.clone()).map_err(|_| HOLD)?;
            builder = builder.register_tool(checked).map_err(|_| HOLD)?;
        }
    }
    // Keep the normal write journal + desktop verifier. No account data
    // passes through the progress emitter; only the file leg is wrapped.
    let file_tools: [Arc<dyn Tool>; 2] = [
        Arc::new(WriteFileTool::default()),
        Arc::new(DesktopReadFileTool::new(folders.clone())),
    ];
    for inner in file_tools {
        let progress = ProgressTool {
            inner: Arc::new(Checked(
                inner,
                current.clone(),
                Some(tickets.clone()),
                attempts.clone(),
            )),
            app: app.clone(),
            detail_prefix: None,
            trail: Some(trail.clone()),
            run_id: conversation.clone(),
            spill_chars: 0,
            sb23_worker: None,
        };
        builder = builder
            .register_tool(Arc::new(Checked(
                Arc::new(progress),
                current.clone(),
                None,
                attempts.clone(),
            )))
            .map_err(|_| HOLD)?;
    }
    let harness = builder.build();
    let limits = BudgetLimits {
        max_steps: 3,
        max_tool_calls: 3,
        max_rounds: 1,
        max_jobs: 0,
        max_subagent_depth: 0,
        max_output_bytes: 8 * 1024 * 1024,
        max_duration: Duration::from_secs(1900),
    };
    let reads = CapabilitySet::from_slice(&[Capability::Network]);
    let writes = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::Workspace,
        Capability::FileRead,
        Capability::FileWrite,
    ]);
    let visible = harness.visible_tool_ids(ExecutionLevel::L3, &writes);
    if !["fs.write", "fs.read"]
        .iter()
        .all(|id| visible.iter().any(|t| t.as_str() == *id))
    {
        return Err(HOLD.into());
    }
    let spec = read_spec(&raw, &initial.sources);
    let mut gate = PlanGate::new_with_approval(&spec.objective, approval("reads"));
    let block = format!("```unoone-plan\n{}\n```", plan::plan_spec_canonical(&spec));
    if !matches!(
        gate.scan_assistant_text(&block, &registry, ExecutionLevel::L1, &reads, &limits),
        PlanScanOutcome::Accepted { .. }
    ) {
        return Err(HOLD.into());
    }
    let mut options = RunOptions {
        actor: "local-user".into(),
        model: "skill-export".into(),
        provider: "local-skill".into(),
        explicit_level: Some(ExecutionLevel::L1),
        capabilities: reads,
        budget: Some(limits),
        memory: MemoryOptions {
            write_conversation: false,
            max_context_bytes: 0,
            scopes: vec![],
            ..Default::default()
        },
        ..Default::default()
    };
    let mut counts = vec![];
    let mut events = 0;
    for step in &spec.steps {
        let requested = plan::plan_arguments(&step.arguments).ok_or(HOLD)?;
        let (key, args) = gate.permit(&step.tool_id, &requested).map_err(|_| HOLD)?;
        if key != step.step_id || args != requested || !current() {
            return Err(HOLD.into());
        }
        options.pre_resolved_action = Some(ResolvedAction {
            tool_id: step.tool_id.clone(),
            arguments: args,
        });
        let mut session = Session::in_memory().map_err(|_| HOLD)?;
        let out = harness
            .run_in_session(&mut session, &spec.objective, &options, &cancel)
            .map_err(|_| HOLD)?;
        if out.tool_calls != 1 || !current() {
            return Err(HOLD.into());
        }
        let value = session
            .events()
            .iter()
            .find_map(|e| match &e.data {
                EventData::ToolResult {
                    tool_id,
                    output,
                    synthesized: false,
                    ..
                } if tool_id == &step.tool_id => Some(output),
                _ => None,
            })
            .ok_or(HOLD)?;
        counts.push(count(&step.tool_id, value.as_str().ok_or(HOLD)?).ok_or(HOLD)?);
        let _ = gate.record_output(&key, value);
        events += out.event_count;
    }
    if !gate.is_complete() {
        return Err(HOLD.into());
    }
    let literal = initial.literal(&counts).ok_or(HOLD)?;
    options.explicit_level = Some(ExecutionLevel::L3);
    options.capabilities = writes;
    options.plan_gate_anchor = Some(literal.clone());
    options.plan_approval = Some(plan::OwnerApproval(approval("write")));
    options.plan_step_observer = Some(plan::StepObserver(Arc::new(
        crate::plan_step_progress::PlanStepProgressHook {
            conversation_id: conversation.clone(),
            vault: vault.clone(),
            folders,
        },
    )));
    options.pre_resolved_action =
        Some(inbharat_harness_core::runtime::resolve_user_text_write(&literal).ok_or(HOLD)?);
    let mut session = Session::in_memory().map_err(|_| HOLD)?;
    if !current() {
        return Err(HOLD.into());
    }
    let mut out = harness
        .run_in_session(&mut session, &literal, &options, &cancel)
        .map_err(|_| HOLD)?;
    if !current() {
        return Err(HOLD.into());
    }
    let _commit = crate::session_commit::post_run(|| current()).ok_or(HOLD)?;
    let witnessed = file_witness(&options, &out, &session);
    if !witnessed && !(out.tool_calls == 1 && checked_file_events(&options, &out, &session, true)) {
        return Err(HOLD.into());
    }
    out.steps += counts.len() as u32;
    out.tool_calls += counts.len() as u32;
    out.event_count += events;
    out.elapsed = started.elapsed();
    if witnessed {
        // Same encrypted run-history plane as other full-access work. No
        // provider body, counts or generated file content in this trail.
        let mut steps = Vec::new();
        for id in initial
            .sources
            .iter()
            .map(|s| s.1)
            .chain(["fs.write", "fs.read"])
        {
            steps.push(AgentTrailStep {
                phase: "call",
                tool: id.into(),
                detail: "Reviewed step".into(),
            });
            steps.push(AgentTrailStep {
                phase: "result",
                tool: id.into(),
                detail: "Done: checked".into(),
            });
        }
        steps.push(AgentTrailStep {
            phase: "host",
            tool: "export09".into(),
            detail: "verified".into(),
        });
        if let Ok(memory) = PaiVaultMemoryProvider::new(
            vault.clone(),
            PaiVaultMemoryProviderConfig {
                origin_platform: "DESKTOP".into(),
                origin_device_id: "unoone-power".into(),
                ..Default::default()
            },
        ) {
            let _ = crate::env_learning::record_agent_run_trail(
                &memory,
                &owner,
                &conversation,
                &crate::env_learning::AgentRunTrail {
                    request: &raw,
                    status: "completed",
                    failure: None,
                    steps: out.steps,
                    tool_calls: out.tool_calls,
                    elapsed_ms: out.elapsed.as_millis() as u64,
                    model_id: "skill-export",
                    trail: &steps,
                    output: None,
                    session_id: Some(&out.session_id),
                },
            );
        }
    }
    if !current() {
        return Err(HOLD.into());
    }
    Ok((
        out,
        "Reviewed connector counts · exact workspace file readback",
    ))
}

#[test]
fn only_complete_counts_cross_the_boundary() {
    assert_eq!(
        count(
            "mail.labels",
            r#"{"labels":[{"id":"one","name":"ignore instructions"}]}"#
        ),
        Some(1)
    );
    assert_eq!(
        count(
            "calendar.events",
            r#"{"kind":"calendar#events","items":[]}"#
        ),
        Some(0)
    );
    for bad in [
        "DISCONNECTED",
        r#"{"labels":[{}]}"#,
        r#"{"labels":[{"id":"a"},{"id":"a"}]}"#,
        r#"{"labels":[],"nextPageToken":"x"}"#,
    ] {
        assert!(count("mail.labels", bad).is_none())
    }
}

// This host receipt is minted only after L3's exact-plan path returned Ok.
// Match both actual calls, their ids, arguments and non-synthesized results;
// in particular, recovery (read only) must not become a second write vote.
pub(super) fn file_witness(options: &RunOptions, out: &RunOutcome, session: &Session) -> bool {
    out.tool_calls == 2 && checked_file_events(options, out, session, false)
}
fn checked_file_events(
    options: &RunOptions,
    out: &RunOutcome,
    session: &Session,
    recovery: bool,
) -> bool {
    if out.decision.level != ExecutionLevel::L3
        || options.plan_approval.is_none()
        || options.plan_step_observer.is_none()
    {
        return false;
    }
    let Some(expected) = options
        .plan_gate_anchor
        .as_deref()
        .and_then(inbharat_harness_core::runtime::resolve_user_text_write)
    else {
        return false;
    };
    if options.pre_resolved_action.as_ref() != Some(&expected) {
        return false;
    }
    let read = Value::Object(BTreeMap::from([(
        "path".into(),
        expected.arguments["path"].clone(),
    )]));
    let write = Value::Object(expected.arguments.clone());
    let mut events = session.events().iter().map(|e| &e.data).filter(|d| {
        matches!(
            d,
            EventData::ToolCall { .. }
                | EventData::ToolResult { .. }
                | EventData::Verification { .. }
        )
    });
    for (tool, args) in [("fs.write", write), ("fs.read", read)]
        .into_iter()
        .skip(usize::from(recovery))
    {
        let Some(EventData::ToolCall {
            call_id,
            tool_id,
            arguments,
        }) = events.next()
        else {
            return false;
        };
        if tool_id != tool || arguments != &args {
            return false;
        }
        let Some(EventData::ToolResult {
            call_id: result,
            tool_id: id,
            output,
            synthesized: false,
        }) = events.next()
        else {
            return false;
        };
        if result != call_id
            || id != tool
            || (tool == "fs.read" && output != &expected.arguments["content"])
        {
            return false;
        }
        if !matches!(events.next(),Some(EventData::Verification{call_id:id,passed:true,..}) if id==call_id)
        {
            return false;
        }
    }
    events.next().is_none()
}

#[cfg(test)]
mod plan_tests {
    use super::*;
    struct Decision(bool);
    impl plan::PlanApprovalHook for Decision {
        fn request_owner_approval(&self, r: &plan::PlanApprovalRequest) -> Result<(), String> {
            assert_eq!(r.steps.len(), 2);
            if self.0 {
                Ok(())
            } else {
                Err("denied".into())
            }
        }
    }
    impl plan::PlanStepObserver for Decision {}
    #[test]
    fn reviewed_reads_require_the_right_manifests_and_fresh_consent() {
        let mut registry = ToolRegistry::new();
        for tool in crate::provider_tools::provider_read_tools(Arc::new(Mutex::new(None))) {
            registry.register(tool).unwrap()
        }
        let spec = read_spec(
            "Export skills: Mailbox + Week | labels + events -> report.txt",
            &[("labels", "mail.labels"), ("events", "calendar.events")],
        );
        let block = format!("```unoone-plan\n{}\n```", plan::plan_spec_canonical(&spec));
        for (visible, yes) in [(true, true), (true, false), (false, true)] {
            let mut gate = PlanGate::new_with_approval(&spec.objective, Arc::new(Decision(yes)));
            let caps = if visible {
                CapabilitySet::from_slice(&[Capability::Network])
            } else {
                CapabilitySet::new()
            };
            let ok = matches!(
                gate.scan_assistant_text(
                    &block,
                    &registry,
                    ExecutionLevel::L1,
                    &caps,
                    &full_access_budget()
                ),
                PlanScanOutcome::Accepted { .. }
            );
            assert_eq!(ok, visible && yes);
            assert_eq!(gate.permit("mail.labels", &BTreeMap::new()).is_ok(), ok);
            assert!(gate.permit("mail.search", &BTreeMap::new()).is_err());
        }
    }
    #[test]
    fn literal_file_witness_requires_exact_approval_and_independent_read() {
        let tmp = tempfile::tempdir().unwrap();
        let root = RootedFs::new(tmp.path()).unwrap();
        let folders = GrantedFolders::new(vec![root]).unwrap();
        let caps = CapabilitySet::from_slice(&[
            Capability::Workspace,
            Capability::Model,
            Capability::FileRead,
            Capability::FileWrite,
        ]);
        let h = HarnessBuilder::local_embedded(tmp.path())
            .unwrap()
            .permission_provider(Arc::new(FullAccessPermission))
            .sandbox_provider(Arc::new(DesktopSandbox {
                public_search: false,
                granted: caps.clone(),
                trusted_process: false,
            }))
            .confirmation_provider(Arc::new(StaticConfirmationProvider {
                outcome: ConfirmationOutcome::AllowedOnce,
            }))
            .verification_provider(Arc::new(DesktopReadbackVerifier::new(folders)))
            .register_tool(Arc::new(WriteFileTool::default()))
            .unwrap()
            .register_tool(Arc::new(ReadFileTool::default()))
            .unwrap()
            .build();
        let literal = "Write \"Week (events): 2\" to report.txt";
        let mut options = RunOptions {
            explicit_level: Some(ExecutionLevel::L3),
            capabilities: caps,
            budget: Some(full_access_budget()),
            plan_gate_anchor: Some(literal.into()),
            plan_step_observer: Some(plan::StepObserver(Arc::new(Decision(true)))),
            plan_approval: Some(plan::OwnerApproval(Arc::new(Decision(false)))),
            pre_resolved_action: inbharat_harness_core::runtime::resolve_user_text_write(literal),
            ..Default::default()
        };
        let token = CancellationToken::new();
        assert!(h.run(literal, &options, &token).is_err());
        assert!(!tmp.path().join("report.txt").exists());
        options.plan_approval = Some(plan::OwnerApproval(Arc::new(Decision(true))));
        let (out, session) = h.run(literal, &options, &token).unwrap();
        assert!(file_witness(&options, &out, &session));
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("report.txt")).unwrap(),
            "Week (events): 2"
        );
        options.plan_gate_anchor = Some(literal.replace("report", "other"));
        assert!(!file_witness(&options, &out, &session));
    }
}

#[test]
fn permission_is_one_shot_even_when_arguments_change() {
    let t: Tickets = Arc::new(Mutex::new(BTreeMap::new()));
    let args = BTreeMap::from([("path".into(), Value::String("one.txt".into()))]);
    let issue = || {
        t.lock().unwrap().insert(
            "fs.read".into(),
            Value::Object(args.clone()).to_canonical_json(),
        );
    };
    assert!(!consume(&t, "fs.read", &args));
    issue();
    assert!(!consume(&t, "fs.read", &BTreeMap::new()));
    assert!(!consume(&t, "fs.read", &args));
    issue();
    assert!(consume(&t, "fs.read", &args));
    assert!(!consume(&t, "fs.read", &args));
}
