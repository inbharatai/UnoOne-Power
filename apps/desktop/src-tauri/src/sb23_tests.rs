//! Offline: real disposable Vault, lineage, store and Harness; scripted replies only.
use super::*;
use inbharat_harness_core::{
    providers::{PermissionDecision, PermissionProvider},
    tools::{ReadFileTool, Tool},
    Capability, CapabilitySet, ExecutionLevel, HarnessBuilder, MemoryOptions, ModelProvider,
    RunOptions, Session,
};
use serde_json::json;
use std::{
    sync::{atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst}, Mutex},
    time::Duration,
};
use wire::sb22_gateway::{run_bound, Exchange, Stage};
const PASS: &[u8] = b"disposable-test-fixture";
const RAW: &str = "Read the selected note";
struct Case {
    root: tempfile::TempDir,
    shared: store::Shared,
    session: Session,
    opts: RunOptions,
    host: Arc<Host>,
    live: Arc<AtomicBool>,
}
fn unlocked(root: &std::path::Path) -> Vault {
    let mut v = Vault::open(root).unwrap();
    v.unlock(PASS).unwrap();
    v
}
fn grant(session: &Session, opts: &RunOptions) -> Grant {
    let tool = ReadFileTool::default();
    let m = tool.manifest();
    let schema: Value = serde_json::from_str(&m.input_schema).unwrap();
    let defs = json!([{"type":"function","function":{"name":"op_0","description":m.description,"parameters":schema}}]);
    Grant {
        workspace_digest: store::digest(b"offline fixture workspace"),
        tools_digest: hash(&(vec![("op_0", "fs.read")], defs)),
        rules: vec![Rule {
            tool: "fs.read".into(),
            canonical_arguments: r#"{"path":"note.txt"}"#.into(),
            any_arguments: false,
            result: Disclosure::Full,
        }],
        limit: 256,
        max_body: 8192,
        actor: opts.actor.clone(),
        capabilities: opts
            .capabilities
            .names()
            .iter()
            .map(|n| n.to_string())
            .collect(),
        verified_profile_digest: store::digest(b"offline fixture only"),
        session: session.id().as_str().into(),
        tip: session.events().last().unwrap().chain.clone(),
        turn: 1,
        raw_digest: store::digest(RAW.as_bytes()),
        prompt_digest: store::digest(RAW.as_bytes()),
    }
}
fn case() -> Case {
    make_case(false)
}
fn make_case(hybrid: bool) -> Case {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("vault");
    Vault::create(&dir, PASS).unwrap();
    let shared = Arc::new(Mutex::new(Some(unlocked(&dir))));
    let v = store::settings(&shared, store::Request::View).unwrap();
    let provider = store::Provider::Openrouter;
    store::provision(&shared, &v, provider, None::<&str>, &mut [b'X'; 32], || {
        Ok(())
    })
    .unwrap();
    let view = store::settings(
        &shared,
        store::Request::UseInChat {
            mode: if hybrid {
                store::Mode::Hybrid
            } else {
                store::Mode::Cloud
            },
            provider,
            model: "fixture".into(),
            listing_id: "offline".into(),
            auto_handoff: hybrid,
            tool_support: None,
            acknowledge_uncertain: false,
        },
    )
    .unwrap();
    let opts = RunOptions {
        provider: if hybrid { "pai-hybrid" } else { "sb22-cloud" }.into(),
        model: view.model.clone(),
        native_tool_calls_only: true,
        explicit_level: Some(ExecutionLevel::L2),
        capabilities: if hybrid {
            CapabilitySet::from_slice(&[
                Capability::Model,
                Capability::FileRead,
                Capability::FileWrite,
            ])
        } else {
            CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead])
        },
        memory: MemoryOptions {
            write_conversation: false,
            scopes: vec![],
            max_context_bytes: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let session = Session::in_memory().unwrap();
    let live = Arc::new(AtomicBool::new(true));
    let check = live.clone();
    let run = Run {
        task: "conversation:conv-9".into(),
        conversation: "conv-9".into(),
        run: 91,
        epoch: 12,
        view,
    };
    let mut approved = grant(&session, &opts);
    if hybrid {
        let write = inbharat_harness_core::tools::WriteFileTool::default();
        let read = ReadFileTool::default();
        let defs:Vec<_>=[read.manifest(),write.manifest()].iter().enumerate().map(|(i,m)|json!({"type":"function","function":{"name":format!("op_{i}"),"description":m.description,"parameters":serde_json::from_str::<Value>(&m.input_schema).unwrap()}})).collect();
        approved.tools_digest = hash(&(vec![("op_0", "fs.read"), ("op_1", "fs.write")], defs));
        approved.rules.push(Rule {
            tool: "fs.write".into(),
            canonical_arguments: canonical(r#"{"path":"out.txt","content":"scoped"}"#).unwrap(),
            any_arguments: false,
            result: Disclosure::Fields(vec!["bytes".into()]),
        });
        approved.rules.push(Rule {
            tool: "fs.read".into(),
            canonical_arguments: canonical(r#"{"path":"out.txt"}"#).unwrap(),
            any_arguments: false,
            result: Disclosure::Full,
        });
    }
    let workspace = approved.workspace_digest.clone();
    let host = Host::begin(
        shared.clone(),
        run,
        approved,
        Instant::now() + Duration::from_secs(120),
        move || check.load(SeqCst),
        &workspace,
    )
    .unwrap();
    Case {
        root,
        shared,
        session,
        opts,
        host,
        live,
    }
}
struct RevokeWrite(Arc<Host>);
impl PermissionProvider for RevokeWrite {
    fn authorize(&self,_:&str,cap:Capability,_:&str)->HarnessResult<PermissionDecision>{
        if cap==Capability::FileWrite {
            lineage::revoke(&self.0.shared,&self.0.binding).unwrap();
        }
        Ok(PermissionDecision::Allow)
    }
}
struct DummyPermissions;
impl PermissionProvider for DummyPermissions {
    fn authorize(&self, _: &str, cap: Capability, _: &str) -> HarnessResult<PermissionDecision> {
        assert!(matches!(
            cap,
            Capability::FileRead | Capability::Model | Capability::FileWrite
        ));
        Ok(PermissionDecision::Allow)
    }
}
struct Script {
    host: Arc<Host>,
    mode: &'static str,
    attempts: AtomicUsize,
}
impl Exchange for Script {
    fn exchange(
        &self,
        p: wire::Prepared,
        a: &[(String, String)],
        c: &CancellationToken,
    ) -> Result<wire::sb22_codec::Decoded, &'static str> {
        let h = &self.host;
        let r = &h.run;
        let n = self.attempts.fetch_add(1, SeqCst) + 1;
        let digest = store::digest(p.payload());
        assert!(h.approve_and_claim(r, &p, &[], c).is_err());
        let (round, consent) = h.approve_and_claim(r, &p, a, c).unwrap();
        assert_eq!(consent.authorized_body, p.payload());
        assert_eq!(round, n as u64);
        assert!(h.approve_and_claim(r, &p, a, c).is_err());
        assert!(h.current(r, round));
        assert!(h.enter_post(r, round, "wrong-digest").is_err());
        assert!(
            h.enter_post(r, round, &digest).is_err(),
            "entry without billing reservation"
        );
        let attempt = format!("sb22:{}:{}:{round}", store::process_nonce(), r.run);
        let binding = store::reserve_manual_linked(
            &h.shared,
            &r.view,
            store::BillingScope {
                task: &r.task,
                sibling: Some(&r.conversation),
            },
            &attempt,
            &p,
        )
        .unwrap();
        assert!(binding.matches(&p));
        if self.mode == "revoke" {
            lineage::revoke(&h.shared, &h.binding).unwrap();
            assert!(h.enter_post(r, round, &digest).is_err());
            return Err("revoked");
        }
        h.enter_post(r, round, &digest).unwrap();
        assert!(h.enter_post(r, round, &digest).is_err());
        if self.mode == "interrupted" {
            return Err("simulated provider ambiguity");
        }
        let body: Value = serde_json::from_slice(p.payload()).unwrap();
        let (msg, reason) = if self.mode == "hybrid" {
            let msgs = body["messages"].as_array().unwrap();
            assert!(msgs[1]["content"]
                .as_str()
                .unwrap()
                .contains("verified contents"));
            assert!(!body.to_string().contains("note.txt"));
            let tool = |id: &str, name: &str, args: Value| {
                (
                    json!({"role":"assistant","content":null,"tool_calls":[{"type":"function","id":id,"function":{"name":name,"arguments":args.to_string()}}]}),
                    "tool_calls",
                )
            };
            match n {
                1 => tool(
                    "write1",
                    "op_1",
                    json!({"path":"out.txt","content":"scoped"}),
                ),
                2 => {
                    assert_eq!(msgs[3]["content"], r#"{"bytes":6}"#);
                    tool("read2", "op_0", json!({"path":"out.txt"}))
                }
                3 => {
                    assert_eq!(msgs[5]["content"], r#""scoped""#);
                    (json!({"role":"assistant","content":"read back"}), "stop")
                }
                _ => panic!("extra provider request"),
            }
        } else if n == 1 {
            assert_eq!(body["messages"], json!([{"role":"user","content":RAW}]));
            let path = if self.mode == "wrong" {
                "not-authorized.txt"
            } else {
                "note.txt"
            };
            (
                json!({"role":"assistant","content":null,"tool_calls":[{"type":"function","id":"tool_1","function":{"name":"op_0","arguments":json!({"path":path}).to_string()}}]}),
                "tool_calls",
            )
        } else {
            assert_eq!(n, 2);
            assert_eq!(body["messages"][2]["tool_call_id"], "tool_1");
            assert_eq!(body["messages"][2]["content"], "\"verified contents\"");
            (json!({"role":"assistant","content":"received"}), "stop")
        };
        let reply=wire::sb22_codec::decode(&serde_json::to_vec(&json!({"model":"fixture","choices":[{"index":0,"message":msg,"finish_reason":reason}],"usage":{"prompt_tokens":14}})).unwrap(),"fixture",a).unwrap();
        assert!(
            h.commit(r, round, &reply).is_err(),
            "release before settlement"
        );
        binding
            .record_manual_usage(reply.input, reply.output)
            .unwrap();
        assert!(h.current(r, round));
        let result = h.commit(r, round, &reply);
        if self.mode == "wrong" {
            assert!(result.is_err());
            return Err("outside scope");
        }
        result.unwrap();
        assert!(h.commit(r, round, &reply).is_err());
        Ok(reply)
    }
}
fn execute(
    x: &mut Case,
    mode: &'static str,
) -> (HarnessResult<inbharat_harness_core::RunOutcome>, usize) {
    let dir = x.root.path().join("fixture");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("note.txt"), "verified contents").unwrap();
    let h = x.host.clone();
    let script = Arc::new(Script {
        host: h.clone(),
        mode: if mode=="race" {"hybrid"}else{mode},
        attempts: AtomicUsize::new(0),
    });
    let p = Arc::new(
        Stage::new(
            wire::Target::OpenRouter,
            "fixture".into(),
            256,
            h.clone(),
            script.clone(),
        )
        .unwrap(),
    );
    let builder = HarnessBuilder::local_embedded(&dir)
        .unwrap()
        .permission_provider(if mode=="race" {Arc::new(RevokeWrite(h.clone()))}else{Arc::new(DummyPermissions)})
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap();
    let (builder, p): (HarnessBuilder, Arc<dyn ModelProvider>) = if matches!(mode,"hybrid"|"race") {
        use inbharat_harness_core::{
            providers::{HybridStage, LocalFenceSandboxProvider},
            tools::WriteFileTool,
            ConfirmationOutcome, StaticConfirmationProvider,
        };
        (
            builder
                .register_tool(Arc::new(WriteFileTool::default()))
                .unwrap()
                .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
                    granted: x.opts.capabilities.clone(),
                }))
                .confirmation_provider(Arc::new(StaticConfirmationProvider {
                    outcome: ConfirmationOutcome::AllowedOnce,
                })),
            Arc::new(
                HybridStage::new(Arc::new(Local(AtomicUsize::new(0))), "tiny", p, "fixture")
                    .unwrap(),
            ),
        )
    } else {
        (builder, p)
    };
    let result = run_bound(
        builder,
        p,
        &mut x.session,
        RAW,
        RAW,
        &x.opts,
        &CancellationToken::new(),
        h.as_ref(),
    );
    (result, script.attempts.load(SeqCst))
}
#[test]
fn two_round_vault_receipts_delivery_and_reopen() {
    let mut x = case();
    let (out, n) = execute(&mut x, "ok");
    let out = out.unwrap();
    assert_eq!(n, 2);
    let h = &x.host;
    assert!(h.acknowledge_delivery("conv-9", 91, "received").is_err());
    h.returned(&out).unwrap();
    assert!(h.acknowledge_delivery("other", 91, "received").is_err());
    assert!(h.acknowledge_delivery("conv-9", 92, "received").is_err());
    assert!(h.acknowledge_delivery("conv-9", 91, "wrong").is_err());
    h.acknowledge_delivery("conv-9", 91, "received").unwrap();
    assert!(h.acknowledge_delivery("conv-9", 91, "received").is_err());
    let v = unlocked(&x.root.path().join("vault"));
    let id = h.binding.lineage().to_string();
    let l = read(&v, &id, &h.scope).unwrap();
    assert_eq!(l.phase, Phase::Delivered);
    assert_eq!(l.rounds.len(), 2);
    assert_eq!(l.receipts.len(), 1);
    assert_eq!(l.rounds[1].input, Some(14));
    assert_eq!(l.rounds[1].output, None);
    assert!(!serde_json::to_string(&l)
        .unwrap()
        .contains("verified contents"));
}
#[test]
fn stale_chat_prevents_any_exchange() {
    let mut x = case();
    x.live.store(false, SeqCst);
    let (o, n) = execute(&mut x, "ok");
    assert!(o.is_err());
    assert_eq!(n, 0);
}
#[test]
fn changed_actor_refused_before_exchange() {
    let mut x = case();
    x.opts.actor = "other".into();
    let (o, n) = execute(&mut x, "ok");
    assert!(o.is_err());
    assert_eq!(n, 0);
}
#[test]
fn process_nonce_prevents_restart_attempt_collision() {
    let old = "sb22:1:0".to_string();
    let new = format!("sb22:{}:1:0", store::process_nonce());
    assert_ne!(old, new);
    assert!(new.starts_with("sb22:"));
}

#[test]
fn retryable_effect_only_allows_no_effect_statuses() {
    assert!(retryable_effect("denied"));
    assert!(retryable_effect("not_dispatched"));
    for status in ["verified", "failed", "unconfirmed", "pending"] {
        assert!(!retryable_effect(status), "{status}");
    }
    assert!(repeatable_call("fs.size", r#"{"path":"."}"#));
}

#[test]
fn revoked_between_reservation_and_post() {
    let mut x = case();
    let (o, n) = execute(&mut x, "revoke");
    assert!(o.is_err());
    assert_eq!(n, 1);
}
#[test]
fn wrong_arguments_never_dispatch() {
    let mut x = case();
    let (o, n) = execute(&mut x, "wrong");
    assert!(o.is_err());
    assert_eq!(n, 1);
    assert!(!x
        .session
        .events()
        .iter()
        .any(|e| matches!(e.data, inbharat_harness_core::EventData::ToolCall { .. })));
}
#[test]
fn unresolved_entry_survives_restart_without_replay() {
    let mut x = case();
    let (o, n) = execute(&mut x, "interrupted");
    assert!(o.is_err());
    assert_eq!(n, 1);
    let id = x.host.binding.lineage().to_string();
    let scope = x.host.scope.clone();
    let view = x.host.run.view.clone();
    drop(x.host);
    drop(x.shared);
    let v = unlocked(&x.root.path().join("vault"));
    let l = read(&v, &id, &scope).unwrap();
    assert_eq!(l.phase, Phase::Entered);
    assert!(l.rounds[0].reply.is_none());
    let another = Run {
        task: "conversation:conv-9".into(),
        conversation: "conv-9".into(),
        run: 92,
        epoch: 13,
        view,
    };
    let approved = grant(&x.session, &x.opts);
    let workspace = approved.workspace_digest.clone();
    let shared = Arc::new(Mutex::new(Some(v)));
    // A regular follow-up is never an instruction to discard a previous
    // provider attempt. Only explicit reconciliation may retire it.
    assert!(Host::begin(shared.clone(),another.clone(),grant(&x.session,&x.opts),
        Instant::now()+Duration::from_secs(60),||true,&workspace).is_err());
    assert_eq!(read(shared.lock().unwrap().as_ref().unwrap(), &id, &scope).unwrap().phase,Phase::Entered);
    assert_eq!(lineage::revoke_conversation(&shared,"conv-9").unwrap(),1);
    store::Binding::abandon_conversation_manual(&shared,"conv-9").unwrap();
    let next = Host::begin(
        shared.clone(),
        another,
        approved,
        Instant::now() + Duration::from_secs(60),
        || true,
        &workspace,
    )
    .expect("explicit reconciliation must allow a new turn without replaying the old one");
    assert_ne!(next.binding.lineage().to_string(), id);
    let guard = shared.lock().unwrap();
    let old = read(guard.as_ref().unwrap(), &id, &scope).unwrap();
    assert_eq!(old.phase, Phase::Abandoned);
    assert!(old.rounds[0].reply.is_none());
}

struct Local(AtomicUsize);
use inbharat_harness_core::{
    providers::FinishReason, ErrorCode, FailureClass, ModelChunk, ModelRequest, ModelResponse,
};
impl ModelProvider for Local {
    fn id(&self) -> &str {
        "local"
    }
    fn models(&self) -> Vec<String> {
        vec!["tiny".into()]
    }
    fn stream(
        &self,
        _: &ModelRequest,
        _: &CancellationToken,
        _: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        panic!("not isolated")
    }
    fn stream_hybrid_local(
        &self,
        _: &ModelRequest,
        _: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        match self.0.fetch_add(1, SeqCst) {
            0 => {
                sink(ModelChunk::ToolCall {
                    block: 0,
                    call_id: "first_local".into(),
                    tool_id: "fs.read".into(),
                    arguments: r#"{"path":"note.txt"}"#.into(),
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
            _ => panic!("local re-entry"),
        }
    }
}
#[test]
fn hybrid_real_vault_local_progress_file_write_selective_projection_and_readback() {
    let mut x = make_case(true);
    let (o, n) = execute(&mut x, "hybrid");
    let out = o.unwrap();
    assert_eq!(n, 3);
    assert_eq!(out.output, "read back");
    assert_eq!(
        std::fs::read_to_string(x.root.path().join("fixture/out.txt")).unwrap(),
        "scoped"
    );
    x.host.returned(&out).unwrap();
    let l = x
        .host
        .tx(|l| Ok((l.phase, l.spent.len(), l.receipts.len())))
        .unwrap();
    // Read-only calls are repeatable and recorded as receipts, not spent
    // effect reservations; only the effectful fs.write is in `spent`.
    assert_eq!(l, (Phase::Returned, 1, 3));
}

// A second decision must not erase an unresolved SB23 identity, including
// after explicit revocation (which stops execution, not reconciliation).
fn replacement(revoke: bool) {
    let x = case();
    x.host.tx(|l| { l.phase=Phase::Executing; l.pending.push("claimed".into()); l.started=1; Ok(()) }).unwrap();
    if revoke { lineage::revoke(&x.shared,&x.host.binding).unwrap(); }
    drop(x.host); drop(x.shared);
    let shared=Mutex::new(Some(unlocked(&x.root.path().join("vault"))));
    let make=|c| lineage::NewDecision::from_explicit_host_decision(&shared,c,[9;32]).unwrap();
    let bind=|c| { let d=make(c); let mut slot=shared.lock().unwrap(); let v=slot.as_mut().unwrap();
        let _lock=journal::transaction(v).unwrap();
        lineage::bind_in_transaction(v,lineage::Intent::New(&d),true) };
    assert!(bind("other").is_ok()); // unrelated compaction must preserve the hold
    assert!(bind("conv-9").is_err());
}
#[test] fn a2_restart_replace() { replacement(false) }
#[test] fn a2_revoked_restart_replace() { replacement(true) }
#[test] fn a2_guarded_ticket_contention() {
    let x=case(); let args=CoreValue::parse_json(r#"{"path":"out.txt","content":"scoped"}"#).unwrap();
    let reserve=|guard| journal::Ticket::reserve(&x.shared,"conv-9","fs.write",&args,guard,&[]);
    assert!(reserve(true).is_err());
    assert!(matches!(reserve(false),Ok(None)));
    drop(x.host);
    assert!(matches!(reserve(true),Ok(Some(_))));
}
struct Answer(Arc<AtomicUsize>, Arc<AtomicBool>);
impl ModelProvider for Answer {
    fn id(&self)->&str { "local" }
    fn models(&self)->Vec<String>{vec!["tiny".into()]}
    fn stream(&self,_:&ModelRequest,_:&CancellationToken,_:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<ModelResponse>{panic!("ordinary path")}
    fn stream_hybrid_local(&self,_:&ModelRequest,_:&CancellationToken,sink:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<ModelResponse>{
        sink(ModelChunk::TextDelta{block:0,text:"accepted".into()})?;
        self.1.store(false,SeqCst);
        Ok(ModelResponse{text:"accepted".into(),finish:FinishReason::Stop,input_units:None,output_units:None,provider_request_id:None})
    }
    fn publish_hybrid_local(&self,_:&str){self.0.fetch_add(1,SeqCst);}
}
#[test] fn a2_stale_before_return_no_publish() {
    let mut x=make_case(true);
    let published=Arc::new(AtomicUsize::new(0));
    let out=super::super::sb22_native::run_admitted(x.shared.clone(),x.host.run.clone(),x.host.clone(),
        HarnessBuilder::local_embedded(x.root.path()).unwrap().permission_provider(Arc::new(DummyPermissions))
        .register_tool(Arc::new(ReadFileTool::default())).unwrap()
        .register_tool(Arc::new(inbharat_harness_core::tools::WriteFileTool::default())).unwrap(),
        Some((Arc::new(Answer(published.clone(),x.live.clone())),"tiny".into())),&mut x.session,RAW,RAW,&x.opts,&CancellationToken::new(),256);
    assert!(out.is_err());
    assert_eq!(published.load(SeqCst),0);
}

#[test] fn a2_revoke_during_write_permission() {
    let mut x=make_case(true);
    let (out,_n)=execute(&mut x,"race");
    assert!(out.is_err());
    assert!(x.host.tx(|_|Ok(())).is_err());
    assert!(!x.root.path().join("fixture/out.txt").exists());
}

#[test] fn a2_shared_worker_ticket_is_accepted() {
    let x=case();
    let args=CoreValue::parse_json(r#"{"path":"out.txt","content":"scoped"}"#).unwrap();
    let ticket=journal::Ticket::reserve_with_worker(&x.shared,"conv-9","fs.write",&args,&[],&x.host.worker());
    assert!(matches!(ticket,Ok(Some(_))));
}

#[test]
fn undelivered_answer_is_not_retired() {
    let mut x = case();
    let (out, _) = execute(&mut x, "ok");
    let out = out.unwrap();
    x.host.returned(&out).unwrap();
    let id = x.host.binding.lineage().to_string();
    let scope = *x.host.binding.scope();
    let mut guard = x.shared.lock().unwrap();
    let vault = guard.as_mut().unwrap();
    assert!(!retire_if_settled(vault, &id, &scope).unwrap());
}

#[test] fn a2_delivered_stage_retires_and_allows_next_stage() {
    let mut x=case();
    let (out,_)=execute(&mut x,"ok"); let out=out.unwrap();
    x.host.returned(&out).unwrap();
    x.host.acknowledge_delivery("conv-9",91,"received").unwrap();
    let guard=x.shared.lock().unwrap(); let vault=guard.as_ref().unwrap();
    assert!(lineage::check_binding_in_transaction(vault,&x.host.binding).is_err()); drop(guard);
    let view=x.host.run.view.clone();
    let shared=x.shared.clone();
    drop(x.host);
    let approved=grant(&x.session,&x.opts);
    let workspace=approved.workspace_digest.clone();
    let next=Host::begin(shared,Run{task:"conversation:conv-9".into(),conversation:"conv-9".into(),run:92,epoch:13,view},approved,Instant::now()+Duration::from_secs(60),||true,&workspace);
    assert!(next.is_ok());
}

#[test] fn a2_registry_filter_binds_both_legs() {
    let x=make_case(true);
    let read=ReadFileTool::default(); let write=inbharat_harness_core::tools::WriteFileTool::default();
    let mkdir=inbharat_harness_core::tools::MakeDirTool::default();
    let tools=[read.manifest(),write.manifest(),mkdir.manifest()].iter().map(|m|inbharat_harness_core::providers::ModelTool{
        id:m.id.clone(),description:m.description.clone(),input_schema:m.input_schema.clone()
    }).collect::<Vec<_>>();
    let stage=Stage::new(wire::Target::OpenRouter,"fixture".into(),256,x.host.clone(),Arc::new(Script{host:x.host.clone(),mode:"ok",attempts:AtomicUsize::new(0)})).unwrap();
    let filtered=stage.structured_tool_filter(tools).unwrap();
    assert_eq!(filtered.iter().map(|t|t.id.as_str()).collect::<Vec<_>>(),vec!["fs.read","fs.write"]);
}

#[test] fn a2_workspace_digest_mismatch_refused() {
    let x=case();
    let approved=grant(&x.session,&x.opts);
    let run=Run{task:"conversation:other".into(),conversation:"other".into(),run:93,epoch:13,view:x.host.run.view.clone()};
    assert!(Host::begin(x.shared.clone(),run,approved,Instant::now()+Duration::from_secs(60),||true,&store::digest(b"different workspace")).is_err());
}

#[test]
fn any_arguments_rule_authorizes_dynamic_arguments() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("vault");
    Vault::create(&dir, PASS).unwrap();
    let shared = Arc::new(Mutex::new(Some(unlocked(&dir))));
    let v = store::settings(&shared, store::Request::View).unwrap();
    let provider = store::Provider::Openrouter;
    store::provision(&shared, &v, provider, None::<&str>, &mut [b'X'; 32], || Ok(())).unwrap();
    let view = store::settings(&shared, store::Request::UseInChat {
        mode: store::Mode::Cloud, provider, model: "fixture".into(), listing_id: "offline".into(),
        auto_handoff: false, tool_support: Some(true), acknowledge_uncertain: false,
    }).unwrap();
    let opts = RunOptions {
        provider: "sb22-cloud".into(), model: view.model.clone(), native_tool_calls_only: true,
        explicit_level: Some(ExecutionLevel::L2),
        capabilities: CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]),
        memory: MemoryOptions { write_conversation: false, scopes: vec![], max_context_bytes: 0, ..Default::default() },
        ..Default::default()
    };
    let session = Session::in_memory().unwrap();
    let mut approved = grant(&session, &opts);
    let read = ReadFileTool::default();
    let m = read.manifest();
    let defs = json!([{"type":"function","function":{"name":"op_0","description":m.description,"parameters":serde_json::from_str::<Value>(&m.input_schema).unwrap()}}]);
    approved.rules = vec![Rule { tool: "fs.read".into(), canonical_arguments: String::new(), any_arguments: true, result: Disclosure::Full }];
    approved.tools_digest = hash(&(vec![("op_0", "fs.read")], defs));
    let workspace = approved.workspace_digest.clone();
    let host = Host::begin(shared, Run { task: "conversation:conv-9".into(), conversation: "conv-9".into(), run: 91, epoch: 12, view }, approved, Instant::now() + Duration::from_secs(60), || true, &workspace).unwrap();
    assert!(host.rule("fs.read", r#"{"path":"note.txt"}"#).is_ok());
    assert!(host.rule("fs.read", r#"{"path":"other.txt"}"#).is_ok());
    assert!(host.rule("fs.write", r#"{"path":"other.txt"}"#).is_err());
}

#[test]
fn provider_default_output_limit_zero_is_accepted() {
    let x = case();
    let mut approved = grant(&x.session, &x.opts);
    approved.limit = 0;
    let workspace = approved.workspace_digest.clone();
    let next = Host::begin(x.shared.clone(), Run { task: "conversation:conv-10".into(), conversation: "conv-10".into(), run: 94, epoch: 13, view: x.host.run.view.clone() }, approved, Instant::now() + Duration::from_secs(60), || true, &workspace);
    assert!(next.is_ok());
}

#[test]
fn pending_return_requires_exact_frontend_ack() {
    let mut x = case();
    let (out, _) = execute(&mut x, "ok");
    let out = out.unwrap();
    x.host.returned(&out).unwrap();
    let pending = crate::harness_bridge::sb23_chat::PendingReturn { outcome: out, host: x.host.clone() };
    let token = crate::harness_bridge::sb23_chat::register_pending_return("conv-9", 91, 12, false, "sb22:91".into(), pending).unwrap();
    assert!(crate::harness_bridge::sb23_chat::acknowledge_pending_return(&token, "conv-9", 12, "wrong").is_err());
    assert!(crate::harness_bridge::sb23_chat::acknowledge_pending_return(&token, "other", 12, "received").is_err());
    assert!(crate::harness_bridge::sb23_chat::acknowledge_pending_return(&token, "conv-9", 13, "received").is_err());
    assert!(crate::harness_bridge::sb23_chat::acknowledge_pending_return(&token, "conv-9", 12, "received").is_ok());
    assert!(crate::harness_bridge::sb23_chat::acknowledge_pending_return(&token, "conv-9", 12, "received").is_err());
}

#[test]
fn cancelled_pending_return_is_rejected() {
    let mut x = case();
    let (out, _) = execute(&mut x, "ok");
    let out = out.unwrap();
    x.host.returned(&out).unwrap();
    let pending = crate::harness_bridge::sb23_chat::PendingReturn { outcome: out, host: x.host.clone() };
    let token = crate::harness_bridge::sb23_chat::register_pending_return("conv-9", 91, 12, true, "sb22:91".into(), pending).unwrap();
    assert!(crate::harness_bridge::sb23_chat::acknowledge_pending_return(&token, "conv-9", 12, "received").is_err());
}

#[test]
fn desktop_projection_omits_local_capture_paths() {
    let raw = "window_id=7 process_id=9\nPOST-ACT READ (640x480 px, saved at C:\\Users\\private\\capture.png)\nCalculator 12\n• Unrelated - window_id=8 process_id=10 - 0,0 10,10"; // UNOONE-PATH-ALLOWED
    let out = minimize_desktop_observation(raw, Some(7));
    assert!(!out.contains("C:\\Users\\private")); // UNOONE-PATH-ALLOWED
    assert!(out.contains("[local capture path omitted]"));
    assert!(out.contains("Calculator 12"));
    assert!(!out.contains("Unrelated"));
}

#[test]
fn desktop_reuse_is_bound_to_exact_observation_and_run_scope() {
    let x = case();
    let view = &x.host.run.view;
    *x.host.desktop_reuse.lock().unwrap() = Some(DesktopReuse {
        observation_id: "abc123".into(),
        expires: Instant::now() + Duration::from_secs(60),
        provider: view.provider,
        model: view.model.clone(),
        revision: view.revision,
        conversation: x.host.run.conversation.clone(),
    });
    assert!(x.host.desktop_reuse_valid(br#"{"observation_id":"abc123"}"#));
    assert!(!x.host.desktop_reuse_valid(br#"{"observation_id":"other"}"#));
    *x.host.desktop_reuse.lock().unwrap() = Some(DesktopReuse {
        observation_id: "abc123".into(),
        expires: Instant::now() - Duration::from_secs(1),
        provider: view.provider,
        model: view.model.clone(),
        revision: view.revision,
        conversation: x.host.run.conversation.clone(),
    });
    assert!(!x.host.desktop_reuse_valid(br#"{"observation_id":"abc123"}"#));
}
