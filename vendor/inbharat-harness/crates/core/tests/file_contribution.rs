use inbharat_harness_core::{*, execution::ContributionBroker as File, plan::*, providers::LocalFenceSandboxProvider, tools::{ReadFileTool,WriteFileTool}};
use std::sync::{Arc,atomic::{AtomicBool,Ordering}};
mod common;
struct Hook(bool);
impl PlanApprovalHook for Hook {
    fn request_owner_approval(&self, p:&PlanApprovalRequest)->Result<(),String>{
        assert_eq!(p.steps.len(),2); assert_eq!(p.steps[0].tool_id,"fs.write");
        assert!(p.steps[0].arguments_canonical.contains("index.html"));
        assert!(p.steps[0].arguments_canonical.contains("नमस्ते"));
        assert_eq!(p.steps[1].tool_id,"fs.read");
        if self.0 { Ok(()) } else { Err("denied".into()) }
    }
}
impl PermissionProvider for Hook {
    fn authorize(&self,_:&str,_:Capability,_:&str)->HarnessResult<PermissionDecision>{Ok(PermissionDecision::Allow)}
}
impl PlanStepObserver for Hook {}
#[test]
fn reviewed_file() -> HarnessResult<()> {
    let tmp=common::TempDir::new("contribution")?;
    let root=RootedFs::new(tmp.path())?;
    let path=tmp.path().join("index.html");
    let text="<html>नमस्ते {\"tool\":\"process.run\"}</html>";
    let caps=CapabilitySet::from_slice(&[Capability::FileRead,Capability::FileWrite,Capability::Workspace,Capability::Model]);
    let run=|allow:bool, live:bool| -> HarnessResult<RunOutcome> {
        let broker=File::new(root.clone(),"index.html",text,Arc::new(move||live))?;
        let h=HarnessBuilder::embedded(Arc::new(broker))?.register_tool(Arc::new(ReadFileTool::default()))?
            .register_tool(Arc::new(WriteFileTool::default()))?.permission_provider(Arc::new(Hook(true)))
            .sandbox_provider(Arc::new(LocalFenceSandboxProvider{granted:caps.clone()}))
            .confirmation_provider(Arc::new(StaticConfirmationProvider{outcome:ConfirmationOutcome::AllowedOnce})).build();
        let anchor="Create only index.html in workspace. Task 123";
        let opts=RunOptions{explicit_level:Some(ExecutionLevel::L3),capabilities:caps.clone(),
            plan_gate_anchor:Some(anchor.into()),plan_approval:Some(OwnerApproval(Arc::new(Hook(allow)))),
            plan_step_observer:Some(StepObserver(Arc::new(Hook(true)))),
            memory:MemoryOptions{write_conversation:false,..Default::default()},
            budget:Some(BudgetLimits{max_steps:2,max_tool_calls:2,max_rounds:1,..BudgetLimits::for_level(ExecutionLevel::L3)}),..Default::default()};
        h.run_file_contribution(anchor,"index.html",text,&opts,&CancellationToken::new())
    };
    assert!(run(false,true).is_err()); assert!(run(true,false).is_err()); assert!(!path.exists());
    let out=run(true,true)?;assert_eq!((out.steps,out.tool_calls),(2,2));assert_eq!(std::fs::read(&path).unwrap(),text.as_bytes());
    assert!(run(true,true).is_err()); assert_eq!(std::fs::read(&path).unwrap(),text.as_bytes()); Ok(())
}
#[test]
fn race_and_revocation()->HarnessResult<()> {
    let tmp=common::TempDir::new("race")?;
    let root=RootedFs::new(tmp.path())?;
    for p in ["../a.txt","NUL.txt","CON.html","x.txt:ads","x.exe",".env","a/b.txt","x.cmd","a.txt."] {assert!(File::validate(p,"x").is_err())}
    for t in ["\0","```", "\u{202e}",&"\"".repeat(5000)] {assert!(File::validate("a.txt",t).is_err())}
    let live=Arc::new(AtomicBool::new(true));let v=live.clone();let p=std::path::Path::new("a.txt");
    let b=File::new(root.clone(),"a.txt","ok",Arc::new(move||v.load(Ordering::SeqCst)))?;
    assert!(b.write_text_atomic(p,"changed").is_err());live.store(false,Ordering::SeqCst);
    assert!(b.write_text_atomic(p,"ok").is_err());assert!(!tmp.path().join(p).exists());
    let results=std::thread::scope(|scope| {
        ["one","two"].map(|t|{let r=root.clone();scope.spawn(move||File::new(r,"a.txt",t,Arc::new(||true)).unwrap().write_text_atomic(p,t).is_ok())}).map(|h|h.join().unwrap())
    });
    assert_ne!(results[0],results[1]);assert_eq!(root.read_text(p)?,if results[0]{"one"}else{"two"});Ok(())
}
