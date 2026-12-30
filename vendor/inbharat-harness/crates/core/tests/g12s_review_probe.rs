use inbharat_harness_core::{
    providers::{FinishReason, ModelChunk, ModelProvider, ModelRequest, ModelResponse, PermissionDecision, PermissionProvider},
    tool_exchange::{HostToolStatus, StructuredDirective, StructuredReply, StructuredToolHistory, WireCallIdentity},
    tools::{ReadFileTool, Tool, ToolArguments, ToolContext, ToolManifest, ToolOutput},
    CancellationToken, Capability, CapabilitySet, ExecutionLevel, HarnessBuilder, HarnessResult, RunOptions, Value,
};
use std::sync::{Arc, Mutex, atomic::{AtomicUsize, Ordering}};
use std::collections::BTreeMap;

const PRIVATE: &str = "local-private-result-should-never-leave";
#[derive(Clone, Copy)]
enum Scenario { RetryThenTool, Prose, Web, SurfaceBatch, Batch, Repeat, RepeatForever, Wait, Stop }
struct Probe { calls: Mutex<Vec<(ModelRequest, Vec<StructuredDirective>, Vec<HostToolStatus>)>>, scenario: Scenario }
fn reply(text: &str, finish: FinishReason) -> StructuredReply {
    StructuredReply { response: ModelResponse { text: text.into(), finish, input_units: None, output_units: None, provider_request_id: None }, identities: vec![] }
}
impl ModelProvider for Probe {
    fn id(&self)->&str { "review-probe" }
    fn models(&self)->Vec<String> { vec!["probe".into()] }
    fn stream(&self,_:&ModelRequest,_:&CancellationToken,_:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<ModelResponse> { panic!("structured path must not fall back") }
    fn structured_tool_exchange(&self)->bool { true }
    fn stream_structured(&self,r:&ModelRequest,h:&StructuredToolHistory,c:&CancellationToken,sink:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<StructuredReply> {
        let mut calls=self.calls.lock().unwrap();
        let n=calls.len();
        calls.push((r.clone(), h.directives().to_vec(), h.batches().iter().flat_map(|b| b.calls.iter().map(|c| c.outcome.clone())).collect()));
        match (self.scenario,n) {
            (Scenario::RetryThenTool,0) => Ok(reply("No tool selected",FinishReason::Stop)),
            (Scenario::RetryThenTool,1) => {
                sink(ModelChunk::ToolCall {block:0,call_id:"call-1".into(),tool_id:"test.read".into(),arguments:"{}".into()})?;
                Ok(StructuredReply {response:reply("",FinishReason::ToolCalls).response,identities:vec![WireCallIdentity {call_id:"call-1".into(),item_id:None,signature:None}]})
            },
            (Scenario::Wait,_) => {
                assert!(c.wait_cancelled(std::time::Duration::from_secs(2)).is_some());
                c.check("fixture.wait")?;
                unreachable!()
            },
            (Scenario::RepeatForever,n) | (Scenario::Repeat,n) if n < 16 && (matches!(self.scenario,Scenario::RepeatForever) || n < 3) => {
                let id=format!("repeat-{n}");
                sink(ModelChunk::ToolCall {block:0,call_id:id.clone(),tool_id:"test.read".into(),arguments:"{}".into()})?;
                Ok(StructuredReply {response:reply("",FinishReason::ToolCalls).response,identities:vec![WireCallIdentity {call_id:id,item_id:None,signature:None}]})
            },
            (Scenario::Batch,0) => {
                for id in ["first","second"] {
                    sink(ModelChunk::ToolCall {block:0,call_id:id.into(),tool_id:"test.write".into(),arguments:"{}".into()})?;
                }
                Ok(StructuredReply {response:reply("",FinishReason::ToolCalls).response,identities:vec![
                    WireCallIdentity {call_id:"first".into(),item_id:None,signature:None},
                    WireCallIdentity {call_id:"second".into(),item_id:None,signature:None},
                ]})
            },
            (Scenario::SurfaceBatch,0) => {
                for (id,tool) in [("first","test.read"),("surface","computer.act")] {
                    sink(ModelChunk::ToolCall {block:0,call_id:id.into(),tool_id:tool.into(),arguments:"{}".into()})?;
                }
                Ok(StructuredReply {response:reply("",FinishReason::ToolCalls).response,identities:vec![
                    WireCallIdentity {call_id:"first".into(),item_id:None,signature:None},
                    WireCallIdentity {call_id:"surface".into(),item_id:None,signature:None},
                ]})
            },
            (Scenario::Prose,0) => Ok(reply("```rust\nfn main() {}\n```",FinishReason::Stop)),
            (Scenario::Web,0) => Ok(reply("I cannot access the web",FinishReason::Stop)),
            _ => Ok(reply("Unable to see the local result.",FinishReason::Stop)),
        }
    }
}
struct TestTool { manifest: ToolManifest, executions: Arc<AtomicUsize> }
impl Tool for TestTool {
    fn manifest(&self)->&ToolManifest { &self.manifest }
    fn validate_arguments(&self,_:&ToolArguments)->HarnessResult<()> { Ok(()) }
    fn execute(&self,_:&ToolArguments,_:&ToolContext<'_>)->HarnessResult<ToolOutput> {
        self.executions.fetch_add(1,Ordering::SeqCst);
        Ok(ToolOutput{ value:Value::String(PRIVATE.into()), model_content:PRIVATE.into(), presentation:BTreeMap::new() })
    }
}
struct Allow;
impl PermissionProvider for Allow {
 fn authorize(&self,_:&str,_:Capability,_:&str)->HarnessResult<PermissionDecision> { Ok(PermissionDecision::Allow) }
}
fn setup(scenario:Scenario)->(inbharat_harness_core::Harness,Arc<Probe>,Arc<AtomicUsize>) {
    let p=Arc::new(Probe{calls:Mutex::new(vec![]),scenario});
    let executions=Arc::new(AtomicUsize::new(0));
    let mut manifest=ReadFileTool::default().manifest().clone(); manifest.id="test.read".into();
    let mut surface_manifest=manifest.clone();surface_manifest.id="computer.act".into();
    let harness=HarnessBuilder::local_embedded(std::env::temp_dir()).unwrap().permission_provider(Arc::new(Allow)).register_model(p.clone()).unwrap()
        .register_tool(Arc::new(TestTool{manifest,executions:executions.clone()})).unwrap()
        .register_tool(Arc::new(TestTool{manifest:surface_manifest,executions:executions.clone()})).unwrap().build();
    (harness,p,executions)
}
fn options()->RunOptions {
    RunOptions{explicit_level:Some(ExecutionLevel::L2),provider:"review-probe".into(),model:"probe".into(),capabilities:CapabilitySet::from_slice(&[Capability::Model,Capability::FileRead]),native_tool_calls_only:true,..Default::default()}
}
#[test]
fn structured_configurations_fail_before_model_or_tool_dispatch() {
    for scenario in [Scenario::RetryThenTool,Scenario::Prose,Scenario::Web,Scenario::SurfaceBatch,Scenario::Repeat] {
        let (h,p,executions)=setup(scenario);
        for level in [ExecutionLevel::L2,ExecutionLevel::L3] {
            let mut o=options();o.explicit_level=Some(level);o.require_initial_tool=true;o.corrective_retries=1;o.web_attempt_retries=1;
            let error=h.run("knowledge: PRIVATE\nuser: inspect",&o,&CancellationToken::new()).unwrap_err();
            assert_eq!(error.operation,"model.structured.binding");
        }
        assert_eq!(p.calls.lock().unwrap().len(),0);assert_eq!(executions.load(Ordering::SeqCst),0);
    }
}
#[test]
fn unsupported_plan_and_surface_stop_before_model_or_tools() {
    for plan in [false,true] {
        let (h,p,executions)=setup(Scenario::Stop); let mut o=options();
        if plan { o.explicit_level=Some(ExecutionLevel::L3);o.plan_gate_anchor=Some("inspect a file".into()); } else { o.require_surface_progress=true; }
        assert!(h.run("inspect a file",&o,&CancellationToken::new()).is_err());
        assert_eq!(p.calls.lock().unwrap().len(),0); assert_eq!(executions.load(Ordering::SeqCst),0);
    }
}
struct FlippingProvider { checks: AtomicUsize, streams: AtomicUsize }
impl ModelProvider for FlippingProvider {
 fn id(&self)->&str { "flipping" } fn models(&self)->Vec<String>{vec!["probe".into()]}
 fn structured_tool_exchange(&self)->bool { self.checks.fetch_add(1,Ordering::SeqCst)>0 }
 fn stream(&self,_:&ModelRequest,_:&CancellationToken,_:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<ModelResponse>{ self.streams.fetch_add(1,Ordering::SeqCst);panic!("must not stream") }
 fn stream_structured(&self,_:&ModelRequest,_:&StructuredToolHistory,_:&CancellationToken,_:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<StructuredReply>{ self.streams.fetch_add(1,Ordering::SeqCst);panic!("must not stream") }
}
#[test]
fn provider_mode_change_is_rechecked_before_dispatch() {
    let p=Arc::new(FlippingProvider{checks:AtomicUsize::new(0),streams:AtomicUsize::new(0)});
    let h=HarnessBuilder::local_embedded(std::env::temp_dir()).unwrap().register_model(p.clone()).unwrap().build();
    let mut o=options();o.provider="flipping".into();
    let error=h.run("assembled PRIVATE content",&o,&CancellationToken::new()).unwrap_err();
    assert_eq!(error.operation,"model.structured.binding");assert_eq!(p.streams.load(Ordering::SeqCst),0);
}

struct Gate { allow: bool, calls: AtomicUsize }
impl inbharat_harness_core::runtime::StructuredRunAuthorizer for Gate {
 fn authorize(&self, scope:&inbharat_harness_core::runtime::StructuredRunScope<'_>)->HarnessResult<()> {
  self.calls.fetch_add(1,Ordering::SeqCst);
  assert!(!scope.raw_user.is_empty());assert!(scope.assembled_prompt.contains(scope.raw_user));
  if self.allow {Ok(())} else {Err(inbharat_harness_core::Failure::invalid("host.authorization","denied"))}
 }
}
fn gate(allow:bool)->Gate {Gate{allow,calls:AtomicUsize::new(0)}}
#[test]
fn authorized_bound_raw_only_reaches_structured_provider_across_retry_and_tool_round() {
 let (h,p,count)=setup(Scenario::RetryThenTool);let mut o=options();o.require_initial_tool=true;
 let mut session=inbharat_harness_core::Session::in_memory().unwrap();
 let raw="inspect the requested file";let assembled="HISTORY private-old\nKNOWLEDGE secret-facts\nUSER: inspect the requested file";
 let binding=h.bind_structured_run(&session,assembled,raw,&o).unwrap();let auth=gate(true);
 h.run_structured_in_session(&mut session,assembled,&o,&CancellationToken::new(),binding,&auth).unwrap();
 assert_eq!(auth.calls.load(Ordering::SeqCst),1);assert_eq!(count.load(Ordering::SeqCst),1);
 let calls=p.calls.lock().unwrap();assert_eq!(calls.len(),3);
 for (req,_,_) in calls.iter() {
  assert!(req.system.is_empty());assert_eq!(req.messages[0].content,raw);
  assert!(req.messages.iter().all(|m|!m.content.contains("private-old")&&!m.content.contains("secret-facts")&&!m.content.contains(PRIVATE)));
 }
 assert!(calls[1].1.contains(&StructuredDirective::RequireInitialTool));
 assert!(calls[2].1.contains(&StructuredDirective::ResultsWithheld));
 assert!(matches!(calls[2].2.as_slice(),[HostToolStatus::Verified{..}]));
}
#[test]
fn absent_denied_or_mismatched_binding_never_dispatches() {
 let (h,p,count)=setup(Scenario::Stop);let o=options();let assembled="private history\nUSER: inspect target";let raw="inspect target";
 let mut session=inbharat_harness_core::Session::in_memory().unwrap();
 assert!(h.bind_structured_run(&session,assembled,"",&o).is_err());
 assert!(h.bind_structured_run(&session,assembled,"different",&o).is_err());
 assert!(h.bind_structured_run(&session,"inspect target inspect target",raw,&o).is_err());
 assert!(h.bind_structured_run(&session,"aaa","aa",&o).is_err());
 assert!(h.bind_structured_run(&session,"ééé","éé",&o).is_err());
 assert!(h.run_in_session(&mut session,assembled,&o,&CancellationToken::new()).is_err());
 let binding=h.bind_structured_run(&session,assembled,raw,&o).unwrap();let denied=gate(false);
 assert!(h.run_structured_in_session(&mut session,assembled,&o,&CancellationToken::new(),binding,&denied).is_err());
 assert_eq!(denied.calls.load(Ordering::SeqCst),1);
 let approved=gate(true);let binding=h.bind_structured_run(&session,assembled,raw,&o).unwrap();
 assert!(h.run_structured_in_session(&mut session,"changed prompt",&o,&CancellationToken::new(),binding,&approved).is_err());
 let binding=h.bind_structured_run(&session,assembled,raw,&o).unwrap();let mut changed=o.clone();changed.model="other".into();
 assert!(h.run_structured_in_session(&mut session,assembled,&changed,&CancellationToken::new(),binding,&approved).is_err());
 let binding=h.bind_structured_run(&session,assembled,raw,&o).unwrap();
 let mut other=inbharat_harness_core::Session::in_memory().unwrap();
 assert!(h.run_structured_in_session(&mut other,assembled,&o,&CancellationToken::new(),binding,&approved).is_err());
 let binding=h.bind_structured_run(&session,assembled,raw,&o).unwrap();let (other_h,_,_)=setup(Scenario::Stop);
 assert!(other_h.run_structured_in_session(&mut session,assembled,&o,&CancellationToken::new(),binding,&approved).is_err());
 let binding=h.bind_structured_run(&session,assembled,raw,&o).unwrap();
 session.append(inbharat_harness_core::EventData::RouteSelected{level:ExecutionLevel::L2,reason:"test".into(),rule_id:"test".into()}).unwrap();
 assert!(h.run_structured_in_session(&mut session,assembled,&o,&CancellationToken::new(),binding,&approved).is_err());
 assert_eq!(approved.calls.load(Ordering::SeqCst),0);assert_eq!(p.calls.lock().unwrap().len(),0);assert_eq!(count.load(Ordering::SeqCst),0);
}
#[test]
fn authorized_surface_batch_executes_and_l3_is_checked() {
 let (h,p,count)=setup(Scenario::SurfaceBatch);let mut session=inbharat_harness_core::Session::in_memory().unwrap();
 let prompt="inspect target";let o=options();let auth=gate(true);
 let binding=h.bind_structured_run(&session,prompt,prompt,&o).unwrap();
 let result = h.run_structured_in_session(&mut session,prompt,&o,&CancellationToken::new(),binding,&auth);
 assert!(result.is_ok());
 assert_eq!(p.calls.lock().unwrap().len(),2);
 assert_eq!(count.load(Ordering::SeqCst),2);
 let mut l3=options();l3.explicit_level=Some(ExecutionLevel::L3);
 let mut s2=inbharat_harness_core::Session::in_memory().unwrap();let b=h.bind_structured_run(&s2,prompt,prompt,&l3).unwrap();
 let l3_result = h.run_structured_in_session(&mut s2,prompt,&l3,&CancellationToken::new(),b,&auth);
 assert!(l3_result.is_err());
 assert_eq!(p.calls.lock().unwrap().len(),2);
 assert_eq!(count.load(Ordering::SeqCst),2);
}
struct RejectVerifier;
impl inbharat_harness_core::VerificationProvider for RejectVerifier {
 fn verify(&self,_:&str,_:&Value,_:&Value)->HarnessResult<()> {Err(inbharat_harness_core::Failure::invalid("test.verify","rejected"))}
}
struct SizedTool { manifest: ToolManifest, count:Arc<AtomicUsize>, size:usize }
impl Tool for SizedTool {
 fn manifest(&self)->&ToolManifest {&self.manifest}
 fn validate_arguments(&self,_:&ToolArguments)->HarnessResult<()> {Ok(())}
 fn execute(&self,_:&ToolArguments,_:&ToolContext<'_>)->HarnessResult<ToolOutput> {
  self.count.fetch_add(1,Ordering::SeqCst);
  Ok(ToolOutput{value:Value::String("x".repeat(self.size)),model_content:"test".into(),presentation:BTreeMap::new()})
 }
}
#[test]
fn verifier_and_output_errors_after_first_effect_stop_the_batch_unconfirmed() {
 for mode in ["verify","manifest","budget"] {
  let p=Arc::new(Probe{calls:Mutex::new(vec![]),scenario:Scenario::Batch});let count=Arc::new(AtomicUsize::new(0));
  // Simulate a write without touching disk. A read-only failure is recoverable.
  let mut manifest=inbharat_harness_core::tools::WriteFileTool::default().manifest().clone();
  manifest.id="test.write".into();
  if mode=="manifest" {manifest.max_output_bytes=8;}
  let size=if mode=="budget" {2000} else {32};
  let mut builder=HarnessBuilder::local_embedded(std::env::temp_dir()).unwrap().permission_provider(Arc::new(Allow))
        .confirmation_provider(Arc::new(inbharat_harness_core::providers::StaticConfirmationProvider {
            outcome: inbharat_harness_core::providers::ConfirmationOutcome::AllowedOnce,
        }))
        .sandbox_provider(Arc::new(inbharat_harness_core::providers::LocalFenceSandboxProvider {
            granted: CapabilitySet::from_slice(&[Capability::Model, Capability::FileWrite]),
        }))
    .register_model(p.clone()).unwrap().register_tool(Arc::new(SizedTool{manifest,count:count.clone(),size})).unwrap();
  if mode=="verify" {builder=builder.verification_provider(Arc::new(RejectVerifier));}
  let h=builder.build();let mut o=options();
  o.capabilities=CapabilitySet::from_slice(&[Capability::Model,Capability::FileWrite]);
  if mode=="budget" {let mut b=inbharat_harness_core::BudgetLimits::for_level(ExecutionLevel::L2);b.max_output_bytes=512;o.budget=Some(b);}
  let mut session=inbharat_harness_core::Session::in_memory().unwrap();let prompt="inspect target";let b=h.bind_structured_run(&session,prompt,prompt,&o).unwrap();
  let err=h.run_structured_in_session(&mut session,prompt,&o,&CancellationToken::new(),b,&gate(true)).unwrap_err();
  assert_eq!(err.operation,"model.structured.effect","{mode}");assert_eq!(count.load(Ordering::SeqCst),1,"{mode}");
  assert_eq!(p.calls.lock().unwrap().len(),1,"{mode}");
  assert!(session.events().iter().any(|e|matches!(&e.data,inbharat_harness_core::EventData::Verification{detail,passed:false,..} if detail=="structured_effect_unconfirmed")),"{mode}");
 }
}

struct ExactRawGate;
impl inbharat_harness_core::runtime::StructuredRunAuthorizer for ExactRawGate {
 fn authorize(&self,scope:&inbharat_harness_core::runtime::StructuredRunScope<'_>)->HarnessResult<()> {
  if scope.raw_user=="inspect target" {Ok(())} else {Err(inbharat_harness_core::Failure::invalid("host.raw","raw user mismatch"))}
 }
}
#[test]
fn host_rejects_wrong_raw_even_when_it_occurs_in_assembled_context() {
 let (h,p,_)=setup(Scenario::Stop);let mut session=inbharat_harness_core::Session::in_memory().unwrap();let o=options();
 let prompt="history: private-old\nUSER: inspect target";
 let binding=h.bind_structured_run(&session,prompt,"private-old",&o).unwrap();
 assert!(h.run_structured_in_session(&mut session,prompt,&o,&CancellationToken::new(),binding,&ExactRawGate).is_err());
 assert_eq!(p.calls.lock().unwrap().len(),0);
}
#[test]
fn enabled_structured_provider_receives_deadline_and_parent_cancellation() {
 for deadline in [true,false] {
  let (h,p,count)=setup(Scenario::Wait);let mut session=inbharat_harness_core::Session::in_memory().unwrap();let mut o=options();
  let mut budget=inbharat_harness_core::BudgetLimits::for_level(ExecutionLevel::L2);budget.max_duration=std::time::Duration::from_millis(if deadline {100} else {2000});o.budget=Some(budget);
  let parent=CancellationToken::new();let child=parent.clone();
  let cancel_thread=if deadline {None} else {Some(std::thread::spawn(move || {std::thread::sleep(std::time::Duration::from_millis(40));child.cancel(inbharat_harness_core::CancelCause::User);}))};
  let binding=h.bind_structured_run(&session,"inspect target","inspect target",&o).unwrap();let start=std::time::Instant::now();
  let err=h.run_structured_in_session(&mut session,"inspect target",&o,&parent,binding,&gate(true)).unwrap_err();
  if let Some(thread)=cancel_thread {thread.join().unwrap();}
  assert!(start.elapsed()<std::time::Duration::from_secs(1));assert!(matches!(err.code,inbharat_harness_core::ErrorCode::Cancelled|inbharat_harness_core::ErrorCode::Timeout));
  assert_eq!(p.calls.lock().unwrap().len(),1);assert_eq!(count.load(Ordering::SeqCst),0);
 }
}
#[test]
fn enabled_repeat_exhaustion_does_not_use_legacy_salvage() {
 let (h,p,count)=setup(Scenario::RepeatForever);let o=options();let mut session=inbharat_harness_core::Session::in_memory().unwrap();
 let b=h.bind_structured_run(&session,"inspect target","inspect target",&o).unwrap();
 let err=h.run_structured_in_session(&mut session,"inspect target",&o,&CancellationToken::new(),b,&gate(true)).unwrap_err();
 assert_eq!(err.operation,"model.structured.repeat");assert_eq!(count.load(Ordering::SeqCst),2);
 assert_eq!(p.calls.lock().unwrap().len(),4);
}
