use inbharat_harness_core::{
    providers::{ConfirmationOutcome, ConfirmationProvider, ConfirmationRequest, PermissionDecision, PermissionProvider, VerificationProvider},
    runtime::ResolvedAction, tools::ListFilesTool, CancelCause, CancellationToken, Capability,
    CapabilitySet, ErrorCode, EventData, ExecutionLevel, Failure, HarnessBuilder, HarnessResult,
    RunOptions, Value,
};
use std::{collections::BTreeMap, path::PathBuf, sync::{Arc, atomic::{AtomicUsize, Ordering}}};

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("rc407-list-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a.txt"), b"fixture").unwrap();
        std::fs::write(root.join("b.md"), b"fixture").unwrap();
        Self(root)
    }
}
impl Drop for Root { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
fn options(path: &str) -> RunOptions {
    RunOptions { explicit_level: Some(ExecutionLevel::L1),
        capabilities: CapabilitySet::from_slice(&[Capability::FileRead]),
        pre_resolved_action: Some(ResolvedAction { tool_id:"fs.list".into(),
            arguments:BTreeMap::from([("path".into(),Value::String(path.into()))]) }), ..RunOptions::default() }
}
fn filtered() -> RunOptions {
    let mut o=options(".");
    o.pre_resolved_action.as_mut().unwrap().arguments.insert("suffix".into(),Value::String(".txt".into()));
    o
}
struct Observe(Arc<AtomicUsize>);
impl VerificationProvider for Observe {
    fn verify(&self, id:&str, args:&Value, output:&Value) -> HarnessResult<()> {
        assert_eq!(id,"fs.list");
        assert_eq!(args, &Value::Object(filtered().pre_resolved_action.unwrap().arguments));
        assert_eq!(output, &Value::Array(vec![Value::String("a.txt".into())]));
        self.0.fetch_add(1,Ordering::SeqCst); Ok(())
    }
}
#[test]
fn real_filtered_list_is_captured_at_existing_verified_dispatch() {
    let root=Root::new(); let calls=Arc::new(AtomicUsize::new(0));
    let h=HarnessBuilder::local_embedded(&root.0).unwrap().register_tool(Arc::new(ListFilesTool::default())).unwrap()
        .verification_provider(Arc::new(Observe(calls.clone()))).build();
    let (receipt,session)=h.run_verified_host_directory(&filtered(), &CancellationToken::new()).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst),1);
    assert_eq!(receipt.entries(), &["a.txt"]);
    assert_eq!(receipt.arguments(), &filtered().pre_resolved_action.unwrap().arguments);
    assert_eq!(receipt.session_id(),session.id().as_str());
    assert!(session.events().iter().any(|e|matches!(&e.data, EventData::ToolResult {call_id,tool_id,output,synthesized:false} if call_id==receipt.host_call_id() && tool_id=="fs.list" && output==&Value::Array(vec![Value::String("a.txt".into())]))));
    assert!(session.events().iter().any(|e|matches!(&e.data, EventData::Verification {call_id,passed:true,..} if call_id==receipt.host_call_id() && e.chain==receipt.verification_chain())));
    assert_eq!(receipt.turn_end_chain(),session.events().last().unwrap().chain);
    assert!(matches!(&session.events().last().unwrap().data,EventData::TurnEnd {reason} if reason=="complete"));
    let (next,_) = h.run_verified_host_directory(&filtered(), &CancellationToken::new()).unwrap();
    assert_ne!(receipt.session_id(),next.session_id()); // gateway must still prevent unauthorized repeats
}
struct Deny;
impl PermissionProvider for Deny {
    fn authorize(&self,_:&str,_:Capability,_:&str)->HarnessResult<PermissionDecision>{Ok(PermissionDecision::Deny{rule_id:"fixture".into(),reason:"denied".into()})}
}
struct Ask;
impl PermissionProvider for Ask {
    fn authorize(&self,_:&str,_:Capability,_:&str)->HarnessResult<PermissionDecision>{Ok(PermissionDecision::Ask)}
}
struct No;
impl ConfirmationProvider for No {
    fn confirm(&self,_:&ConfirmationRequest)->HarnessResult<ConfirmationOutcome>{Ok(ConfirmationOutcome::Denied)}
}
struct Reject;
impl VerificationProvider for Reject {
    fn verify(&self,_:&str,_:&Value,_:&Value)->HarnessResult<()>{Err(Failure::invalid("fixture.verify","denied"))}
}
struct Stop(CancellationToken);
impl VerificationProvider for Stop {
    fn verify(&self,_:&str,_:&Value,_:&Value)->HarnessResult<()>{self.0.cancel(CancelCause::User);Ok(())}
}
#[test]
fn existing_permission_confirmation_and_verifier_denials_withhold_receipt() {
    let root=Root::new();
    let base=|| HarnessBuilder::local_embedded(&root.0).unwrap().register_tool(Arc::new(ListFilesTool::default())).unwrap();
    assert_eq!(base().permission_provider(Arc::new(Deny)).build().run_verified_host_directory(&filtered(),&CancellationToken::new()).err().unwrap().code,ErrorCode::PermissionDenied);
    assert!(base().permission_provider(Arc::new(Ask)).confirmation_provider(Arc::new(No)).build().run_verified_host_directory(&filtered(),&CancellationToken::new()).is_err());
    assert_eq!(base().verification_provider(Arc::new(Reject)).build().run_verified_host_directory(&filtered(),&CancellationToken::new()).err().unwrap().operation,"fixture.verify");
    let token=CancellationToken::new();
    assert_eq!(base().verification_provider(Arc::new(Stop(token.clone()))).build().run_verified_host_directory(&filtered(),&token).err().unwrap().code,ErrorCode::Cancelled);
}
#[test]
fn scope_root_and_cancellation_fail_closed() {
    let root=Root::new(); let h=HarnessBuilder::local_embedded(&root.0).unwrap().register_tool(Arc::new(ListFilesTool::default())).unwrap().build();
    let mut cases=vec![options("..")];
    let mut wrong=options("."); wrong.pre_resolved_action.as_mut().unwrap().tool_id="fs.read".into(); cases.push(wrong);
    let mut extra=options("."); extra.pre_resolved_action.as_mut().unwrap().arguments.insert("unexpected".into(),Value::Bool(true)); cases.push(extra);
    let mut suffix=options("."); suffix.pre_resolved_action.as_mut().unwrap().arguments.insert("suffix".into(),Value::Bool(true)); cases.push(suffix);
    let mut broad=options("."); broad.capabilities=CapabilitySet::from_slice(&[Capability::FileRead,Capability::FileWrite]);cases.push(broad);
    let mut veto=options("."); veto.tools_veto=true;cases.push(veto);
    let mut l2=options("."); l2.explicit_level=Some(ExecutionLevel::L2);cases.push(l2);
    for case in cases { assert!(h.run_verified_host_directory(&case,&CancellationToken::new()).is_err()); }
    let cancelled=CancellationToken::new();cancelled.cancel(CancelCause::User);
    assert_eq!(h.run_verified_host_directory(&options("."),&cancelled).err().unwrap().code,ErrorCode::Cancelled);
    assert!(h.run_verified_host_read(&options("."),&CancellationToken::new()).is_err());
}

// Fixture verifies that a host registry returning a malformed result cannot mint
// a directory receipt, even if the registered verifier accepts it.
struct BadOutput(inbharat_harness_core::tools::ToolManifest);
impl inbharat_harness_core::tools::Tool for BadOutput {
    fn manifest(&self)->&inbharat_harness_core::tools::ToolManifest {&self.0}
    fn validate_arguments(&self,_:&inbharat_harness_core::tools::ToolArguments)->HarnessResult<()> {Ok(())}
    fn execute(&self,_:&inbharat_harness_core::tools::ToolArguments,_:&inbharat_harness_core::tools::ToolContext<'_>)->HarnessResult<inbharat_harness_core::tools::ToolOutput> {
        Ok(inbharat_harness_core::tools::ToolOutput{value:Value::Array(vec![Value::Bool(true)]),model_content:"not a name".into(),presentation:BTreeMap::new()})
    }
}
#[test]
fn malformed_canonical_output_cannot_mint_a_directory_receipt() {
    use inbharat_harness_core::tools::Tool;
    let root=Root::new(); let manifest=ListFilesTool::default().manifest().clone();
    let h=HarnessBuilder::local_embedded(&root.0).unwrap().register_tool(Arc::new(BadOutput(manifest))).unwrap().build();
    assert!(h.run_verified_host_directory(&filtered(),&CancellationToken::new()).is_err());
}
