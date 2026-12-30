use inbharat_harness_core::{
    providers::{FinishReason, ModelChunk, ModelProvider, ModelRequest, ModelResponse, PermissionDecision, PermissionProvider, StaticConfirmationProvider, ConfirmationOutcome},
    runtime::{StructuredRunAuthorizer, StructuredRunScope},
    tool_exchange::{HostToolStatus, StructuredReply, StructuredToolHistory, WireCallIdentity},
    tools::{ReadFileTool, SideEffect, ConfirmationMode, Tool, ToolArguments, ToolContext, ToolManifest, ToolOutput},
    CancellationToken, CancelCause, Capability, CapabilitySet, ExecutionLevel, HarnessBuilder, HarnessResult, RunOptions, Session, Value,
};
use std::{collections::BTreeMap, sync::{Arc, Mutex, mpsc, atomic::{AtomicUsize, Ordering}}, time::{Duration, Instant}};

#[derive(Clone, Copy)]
enum Mode { SameBatch, NextBatch, Different, WaitDeadline, WaitCancelSuccess, LocalRepeat }
struct Provider { mode: Mode, calls: AtomicUsize, outcomes: Mutex<Vec<Vec<HostToolStatus>>> }
fn response(finish: FinishReason)->ModelResponse { ModelResponse{text:"done".into(),finish,input_units:None,output_units:None,provider_request_id:None} }
fn emit(sink:&mut dyn FnMut(ModelChunk)->HarnessResult<()>, calls:&[(&str,&str,&str)]) -> HarnessResult<Vec<WireCallIdentity>> {
 let mut ids=vec![];
 for (n,(id,tool,args)) in calls.iter().enumerate() {
  sink(ModelChunk::ToolCall{block:n as u32,call_id:(*id).into(),tool_id:(*tool).into(),arguments:(*args).into()})?;
  ids.push(WireCallIdentity{call_id:(*id).into(),item_id:None,signature:None});
 }
 Ok(ids)
}
impl ModelProvider for Provider {
 fn id(&self)->&str {"effect-probe"}
 fn models(&self)->Vec<String>{vec!["m".into()]}
 fn structured_tool_exchange(&self)->bool {!matches!(self.mode,Mode::LocalRepeat)}
 fn stream(&self,_:&ModelRequest,_:&CancellationToken,sink:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<ModelResponse> {
  let n=self.calls.fetch_add(1,Ordering::SeqCst);
  if n<2 {let id=format!("local-{n}");emit(sink,&[(&id,"test.write",r#"{"a":1,"b":2}"#)])?;Ok(response(FinishReason::ToolCalls))} else {Ok(response(FinishReason::Stop))}
 }
 fn stream_structured(&self,_:&ModelRequest,h:&StructuredToolHistory,_:&CancellationToken,sink:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<StructuredReply> {
  let n=self.calls.fetch_add(1,Ordering::SeqCst);
  self.outcomes.lock().unwrap().push(h.batches().iter().flat_map(|b|b.calls.iter().map(|c|c.outcome.clone())).collect());
  let calls:Vec<(&str,&str,&str)>=match (self.mode,n) {
   (Mode::SameBatch,0)=>vec![("a","test.write",r#"{"a":1,"b":2}"#),("b","test.write",r#"{"b":2,"a":1}"#)],
   (Mode::NextBatch,0)=>vec![("a","test.write",r#"{"a":1,"b":2}"#)],
   (Mode::NextBatch,1)=>vec![("b","test.write",r#"{"b":2,"a":1}"#)],
   (Mode::Different,0)=>vec![("a","test.write",r#"{"a":1}"#),("b","test.write",r#"{"a":2}"#)],
   (Mode::WaitDeadline|Mode::WaitCancelSuccess,0)=>vec![("a","test.write","{}"),("b","test.other","{}")],
   _=>vec![],
  };
  if calls.is_empty() {return Ok(StructuredReply{response:response(FinishReason::Stop),identities:vec![]});}
  Ok(StructuredReply{response:response(FinishReason::ToolCalls),identities:emit(sink,&calls)?})
 }
}
struct FixtureTool {manifest:ToolManifest, count:Arc<AtomicUsize>, wait:bool, return_success:bool, started:Mutex<Option<mpsc::Sender<()>>>, observed:Arc<Mutex<Option<CancelCause>>>}
impl Tool for FixtureTool {
 fn manifest(&self)->&ToolManifest{&self.manifest}
 fn validate_arguments(&self,_:&ToolArguments)->HarnessResult<()> {Ok(())}
 fn execute(&self,_:&ToolArguments,ctx:&ToolContext<'_>)->HarnessResult<ToolOutput> {
  self.count.fetch_add(1,Ordering::SeqCst);
  if self.wait {
   if let Some(tx)=self.started.lock().unwrap().take(){tx.send(()).unwrap();}
   let cause=ctx.cancel.wait_cancelled(Duration::from_secs(3));
   *self.observed.lock().unwrap()=cause;
   assert!(cause.is_some(),"bounded token must cancel while tool is running");
   if !self.return_success {ctx.cancel.check("fixture.tool")?;}
  }
  Ok(ToolOutput{value:Value::String("done".into()),model_content:"done".into(),presentation:BTreeMap::new()})
 }
}
struct Allow;
impl PermissionProvider for Allow {fn authorize(&self,_:&str,_:Capability,_:&str)->HarnessResult<PermissionDecision>{Ok(PermissionDecision::Allow)}}
impl StructuredRunAuthorizer for Allow {fn authorize(&self,_:&StructuredRunScope<'_>)->HarnessResult<()> {Ok(())}}
fn options()->RunOptions {RunOptions{explicit_level:Some(ExecutionLevel::L2),provider:"effect-probe".into(),model:"m".into(),native_tool_calls_only:true,capabilities:CapabilitySet::from_slice(&[Capability::Model,Capability::FileRead]),..Default::default()}}
fn setup(mode:Mode,started:Option<mpsc::Sender<()>>)->(inbharat_harness_core::Harness,Arc<Provider>,Arc<AtomicUsize>,Arc<AtomicUsize>,Arc<Mutex<Option<CancelCause>>>) {
 let provider=Arc::new(Provider{mode,calls:AtomicUsize::new(0),outcomes:Mutex::new(vec![])});
 let first=Arc::new(AtomicUsize::new(0));let second=Arc::new(AtomicUsize::new(0));let observed=Arc::new(Mutex::new(None));
 let mut manifest=ReadFileTool::default().manifest().clone();manifest.id="test.write".into();manifest.side_effect=SideEffect::Write;manifest.confirmation=ConfirmationMode::OnSideEffect;
 let mut other=manifest.clone();other.id="test.other".into();
 let harness=HarnessBuilder::local_embedded(std::env::temp_dir()).unwrap().permission_provider(Arc::new(Allow))
  .confirmation_provider(Arc::new(StaticConfirmationProvider{outcome:ConfirmationOutcome::AllowedOnce}))
  .register_model(provider.clone()).unwrap()
  .register_tool(Arc::new(FixtureTool{manifest,count:first.clone(),wait:matches!(mode,Mode::WaitDeadline|Mode::WaitCancelSuccess),return_success:matches!(mode,Mode::WaitCancelSuccess),started:Mutex::new(started),observed:observed.clone()})).unwrap()
  .register_tool(Arc::new(FixtureTool{manifest:other,count:second.clone(),wait:false,return_success:false,started:Mutex::new(None),observed:observed.clone()})).unwrap().build();
 (harness,provider,first,second,observed)
}
#[test]
fn repeated_effectful_calls_are_suppressed_within_and_across_batches() {
 for mode in [Mode::SameBatch,Mode::NextBatch] {
  let (h,p,first,_,_)=setup(mode,None);let mut session=Session::in_memory().unwrap();let o=options();let prompt="perform a task";
  let binding=h.bind_structured_run(&session,prompt,prompt,&o).unwrap();
  h.run_structured_in_session(&mut session,prompt,&o,&CancellationToken::new(),binding,&Allow).unwrap();
  assert_eq!(first.load(Ordering::SeqCst),1);
  let outcomes=p.outcomes.lock().unwrap();let final_batch=outcomes.last().unwrap();
  assert_eq!(final_batch.len(),2);assert!(matches!(final_batch[0],HostToolStatus::Verified{..}));assert_eq!(final_batch[1],HostToolStatus::NotDispatched);
 }
}
#[test]
fn distinct_effectful_arguments_are_not_conflated() {
 let (h,_,first,_,_)=setup(Mode::Different,None);let mut s=Session::in_memory().unwrap();let o=options();let prompt="perform a task";
 let binding=h.bind_structured_run(&s,prompt,prompt,&o).unwrap();h.run_structured_in_session(&mut s,prompt,&o,&CancellationToken::new(),binding,&Allow).unwrap();
 assert_eq!(first.load(Ordering::SeqCst),2);
}
#[test]
fn local_repeat_behavior_is_unchanged() {
 let (h,_,first,_,_)=setup(Mode::LocalRepeat,None);h.run("perform a task",&options(),&CancellationToken::new()).unwrap();
 assert_eq!(first.load(Ordering::SeqCst),2);
}
#[test]
fn tool_observes_deadline_or_parent_cancel_and_stops_batch_unconfirmed() {
 for mode in [Mode::WaitDeadline,Mode::WaitCancelSuccess] {
  let (tx,rx)=mpsc::channel();let (h,p,first,second,observed)=setup(mode,Some(tx));let mut s=Session::in_memory().unwrap();let mut o=options();
  let mut limits=inbharat_harness_core::BudgetLimits::for_level(ExecutionLevel::L2);limits.max_duration=Duration::from_millis(if matches!(mode,Mode::WaitDeadline){300}else{3000});o.budget=Some(limits);
  let parent=CancellationToken::new();let thread=if matches!(mode,Mode::WaitCancelSuccess) {let child=parent.clone();Some(std::thread::spawn(move||{rx.recv_timeout(Duration::from_secs(2)).unwrap();child.cancel(CancelCause::User);}))} else {None};
  let prompt="perform a task";let binding=h.bind_structured_run(&s,prompt,prompt,&o).unwrap();let start=Instant::now();
  let err=h.run_structured_in_session(&mut s,prompt,&o,&parent,binding,&Allow).unwrap_err();
  if let Some(thread)=thread{thread.join().unwrap();}
  assert_eq!(err.operation,"model.structured.effect");assert!(start.elapsed()<Duration::from_secs(2));
  assert_eq!(first.load(Ordering::SeqCst),1);assert_eq!(second.load(Ordering::SeqCst),0);assert_eq!(p.calls.load(Ordering::SeqCst),1);
  assert_eq!(*observed.lock().unwrap(),Some(if matches!(mode,Mode::WaitDeadline){CancelCause::Deadline}else{CancelCause::User}));
  assert!(s.events().iter().any(|e|matches!(&e.data,inbharat_harness_core::EventData::Verification{detail,passed:false,..} if detail=="structured_effect_unconfirmed")));
 }
}
