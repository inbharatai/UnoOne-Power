use super::*;
use crate::providers::{ModelChunk, ModelProvider, PermissionDecision, VerificationProvider};
use crate::tool_exchange::{HostToolStatus, StructuredReply, StructuredToolHistory, WireCallIdentity};
use crate::tools::{ReadFileTool, Tool, ToolArguments, ToolContext, ToolManifest, ToolOutput};
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
#[test]
fn pre_effect_invalid_input_operation_matches_exact_and_dotted_namespaces() {
    for operation in [
        "pai.browser_tool",
        "pai.browser_tool.open",
        "pai.computer_act",
        "pai.computer_act.dispatch",
        "pai.tool",
        "pai.tool.args",
        "pai.doc_create",
        "pai.workspace_patch",
        "fs.write",
        "browser.binding",
        "web.search.query",
        "public.search",
        "research.page",
        "doc.create.render",
    ] {
        assert!(pre_effect_invalid_input_operation(operation), "{operation}");
    }
    for operation in [
        "pai.browser_toolish",
        "fsx.write",
        "browsers.binding",
        "web.searchx",
        "doc.creates",
    ] {
        assert!(!pre_effect_invalid_input_operation(operation), "{operation}");
    }
}

struct BlockingProvider;
impl ModelProvider for BlockingProvider {
 fn id(&self)->&str { "blocked-fixture" }
 fn models(&self)->Vec<String> { vec!["m".into()] }
 fn structured_tool_exchange(&self)->bool { true }
 fn stream(&self,_:&ModelRequest,_:&CancellationToken,_:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<crate::providers::ModelResponse> { panic!("legacy stream") }
 fn stream_structured(&self,_:&ModelRequest,_:&StructuredToolHistory,token:&CancellationToken,_:&mut dyn FnMut(ModelChunk)->HarnessResult<()>)->HarnessResult<StructuredReply> {
   assert!(token.wait_cancelled(Duration::from_secs(2)).is_some()); token.check("fixture.wait")?;
   unreachable!()
 }
}
fn blocked_call(parent: &CancellationToken, duration: Duration) -> (Failure, Duration) {
 let mut limits=crate::budget::BudgetLimits::for_level(ExecutionLevel::L2);limits.max_duration=duration;
 let budget=Budget::new(limits);
 let mut registry=crate::providers::ModelRegistry::new();registry.register(Arc::new(BlockingProvider)).unwrap();
 let request=ModelRequest {request_id:"r1".into(),provider:"blocked-fixture".into(),model:"m".into(),system:String::new(),messages:vec![],tools:vec![],attachments:vec![],max_output_bytes:1024};
 let mut prepared=registry.prepare(request).unwrap();
 let history=StructuredToolHistory::new("fixture".into(),1);
 let start=Instant::now();
 let err=prepared.stream_structured("synthetic",&history,parent,&budget,&mut |_| Ok(())).err().unwrap();
 (err,start.elapsed())
}
#[test]
fn cooperative_structured_provider_observes_run_deadline() {
 let parent=CancellationToken::new(); let (failure,elapsed)=blocked_call(&parent,Duration::from_millis(80));
 assert_eq!(failure.code,ErrorCode::Cancelled);assert_eq!(failure.message,"deadline");
 assert!(elapsed<Duration::from_secs(1));assert!(!parent.is_cancelled());
}
#[test]
fn cooperative_structured_provider_observes_parent_cancellation() {
 let parent=CancellationToken::new();let child=parent.clone();
 let thread=std::thread::spawn(move || {std::thread::sleep(Duration::from_millis(30));child.cancel(crate::CancelCause::User);});
 let (failure,elapsed)=blocked_call(&parent,Duration::from_secs(2));thread.join().unwrap();
 assert_eq!(failure.code,ErrorCode::Cancelled);assert_eq!(failure.message,"user");assert!(elapsed<Duration::from_secs(1));
}
struct EffectTool { manifest: ToolManifest, count: Arc<AtomicUsize>, bytes: usize }
impl Tool for EffectTool {
 fn manifest(&self)->&ToolManifest {&self.manifest}
 fn validate_arguments(&self,_:&ToolArguments)->HarnessResult<()> {Ok(())}
 fn execute(&self,_:&ToolArguments,_:&ToolContext<'_>)->HarnessResult<ToolOutput> {
  self.count.fetch_add(1,Ordering::SeqCst);
  Ok(ToolOutput{value:Value::String("x".repeat(self.bytes)),model_content:"ok".into(),presentation:std::collections::BTreeMap::new()})
 }
}
struct Allow;
impl PermissionProvider for Allow {fn authorize(&self,_:&str,_:Capability,_:&str)->HarnessResult<PermissionDecision>{Ok(PermissionDecision::Allow)}}
struct Reject;
impl VerificationProvider for Reject {fn verify(&self,_:&str,_:&Value,_:&Value)->HarnessResult<()> {Err(Failure::invalid("fixture.verify","rejected"))}}
#[test]
fn tracking_distinguishes_pre_execution_and_post_effect_errors() {
 for mode in ["verify","manifest-output","budget-output","pre-execution"] {
  let count=Arc::new(AtomicUsize::new(0));let mut manifest=ReadFileTool::default().manifest().clone();manifest.id="test.effect".into();
  if mode=="manifest-output" {manifest.max_output_bytes=8;}
  let size=if mode=="manifest-output" {32} else {2};
  let mut builder=HarnessBuilder::local_embedded(std::env::temp_dir()).unwrap().permission_provider(Arc::new(Allow))
   .register_tool(Arc::new(EffectTool{manifest,count:count.clone(),bytes:size})).unwrap();
  if mode=="verify" {builder=builder.verification_provider(Arc::new(Reject));}
  let harness=builder.build();let dispatch=harness.tool_dispatch();
  let mut limits=crate::budget::BudgetLimits::for_level(ExecutionLevel::L2);
  if mode=="budget-output" {limits.max_output_bytes=1;}
  let mut budget=Budget::new(limits);let mut started=false;
  let id=if mode=="pre-execution" {"missing"} else {"test.effect"};
  let result=dispatch.execute_tracked(id,"c1",&ToolArguments::new(),"actor",ExecutionLevel::L2,
    &CapabilitySet::from_slice(&[Capability::FileRead]),&mut budget,&CancellationToken::new(),&mut |_| Ok(()),&mut started);
  assert!(result.is_err(),"{mode}");assert_eq!(started,mode!="pre-execution","{mode}");
  assert_eq!(count.load(Ordering::SeqCst),usize::from(mode!="pre-execution"),"{mode}");
  if started {
   let mut session=Session::in_memory().unwrap();
   session.append(EventData::TurnStart{turn:1}).unwrap();session.append(EventData::StepStart{turn:1,step:1,attempt:1}).unwrap();
   session.append(EventData::ToolCall{call_id:"c1".into(),tool_id:"test.effect".into(),arguments:Value::Object(Default::default())}).unwrap();
   let mut batch = || -> HarnessResult<()> {
    structured_effect_unconfirmed::<()>(&mut session,"c1","test.effect")?;
    // A second tool must never be reached after the uncertain first effect.
    dispatch.execute_tracked("test.effect","c2",&ToolArguments::new(),"actor",ExecutionLevel::L2,
      &CapabilitySet::from_slice(&[Capability::FileRead]),&mut budget,&CancellationToken::new(),&mut |_| Ok(()),&mut started)?;
    Ok(())
   };
   assert!(batch().is_err());assert_eq!(count.load(Ordering::SeqCst),1);
   assert!(session.events().iter().any(|e|matches!(&e.data,EventData::Verification{detail,passed:false,..} if detail=="structured_effect_unconfirmed")));
  }
 }
}
#[test]
fn unconfirmed_event_is_never_reported_as_failed_or_verified() {
 let mut session=Session::in_memory().unwrap();
 session.append(EventData::TurnStart{turn:1}).unwrap();
 session.append(EventData::StepStart{turn:1,step:1,attempt:1}).unwrap();
 session.append(EventData::ToolCall{call_id:"id".into(),tool_id:"test.effect".into(),arguments:Value::Object(Default::default())}).unwrap();
 session.append(EventData::ToolResult{call_id:"id".into(),tool_id:"test.effect".into(),output:Value::String("effect outcome unconfirmed".into()),synthesized:false}).unwrap();
 session.append(EventData::Verification{call_id:"id".into(),passed:false,detail:"structured_effect_unconfirmed".into()}).unwrap();
 let mut h=StructuredToolHistory::new(session.id().as_str().into(),1);
 let response=crate::providers::ModelResponse{text:String::new(),finish:FinishReason::ToolCalls,input_units:None,output_units:None,provider_request_id:None};
 let batch=h.admit("r".into(),&response,&[("id".into(),"test.effect".into(),"{}".into())],vec![WireCallIdentity{call_id:"id".into(),item_id:None,signature:None}],&["test.effect".into()]).unwrap().unwrap();
 assert!(h.record(batch.clone(),session.events(),std::collections::BTreeMap::from([("id".into(),Value::String("unexpected".into()))])).is_err());
 assert!(h.batches().is_empty());
 h.record(batch,session.events(),std::collections::BTreeMap::new()).unwrap();
 assert!(h.batches()[0].calls[0].verified_output().is_none());
 assert_eq!(h.batches()[0].calls[0].outcome,HostToolStatus::Unconfirmed);
}
