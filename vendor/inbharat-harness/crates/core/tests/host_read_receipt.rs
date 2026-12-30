use inbharat_harness_core::{
    providers::VerificationProvider, runtime::ResolvedAction, tools::ReadFileTool, CancelCause,
    CancellationToken, Capability, CapabilitySet, ExecutionLevel, Failure, HarnessBuilder,
    HarnessResult, RunOptions, Value,
};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "rc407-host-receipt-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(
            root.join("fixture.txt"),
            "the private fixture is not a provider message",
        )
        .unwrap();
        Self(root)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn options(path: &str) -> RunOptions {
    RunOptions {
        explicit_level: Some(ExecutionLevel::L1),
        capabilities: CapabilitySet::from_slice(&[Capability::FileRead]),
        pre_resolved_action: Some(ResolvedAction {
            tool_id: "fs.read".into(),
            arguments: BTreeMap::from([("path".into(), Value::String(path.into()))]),
        }),
        ..RunOptions::default()
    }
}

#[test]
fn rc407_actual_verified_read_mints_one_typed_receipt_without_a_model() {
    let root = Root::new();
    let harness = HarnessBuilder::local_embedded(&root.0)
        .unwrap()
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap()
        .build();
    let (receipt, session) = harness
        .run_verified_host_read(&options("fixture.txt"), &CancellationToken::new())
        .unwrap();
    assert_eq!(
        receipt.output(),
        "the private fixture is not a provider message"
    );
    assert_eq!(receipt.path(), "fixture.txt");
    assert_eq!(receipt.session_id(), session.id().as_str());
    assert!(session.events().iter().any(|event| matches!(&event.data,inbharat_harness_core::EventData::Verification{call_id,passed:true,..} if call_id==receipt.host_call_id() && event.chain==receipt.verification_chain())));
    assert_eq!(
        receipt.turn_end_chain(),
        session.events().last().unwrap().chain
    );
    let (second, _) = harness
        .run_verified_host_read(&options("fixture.txt"), &CancellationToken::new())
        .unwrap();
    assert_ne!(second.session_id(), receipt.session_id());
}

struct Reject;
impl VerificationProvider for Reject {
    fn verify(&self, _: &str, _: &Value, _: &Value) -> HarnessResult<()> {
        Err(Failure::invalid("fixture.verify", "read rejected"))
    }
}
#[test]
fn rc407_failed_verification_cannot_mint_a_receipt() {
    let root = Root::new();
    let harness = HarnessBuilder::local_embedded(&root.0)
        .unwrap()
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap()
        .verification_provider(Arc::new(Reject))
        .build();
    let result = harness.run_verified_host_read(&options("fixture.txt"), &CancellationToken::new());
    assert_eq!(result.err().unwrap().operation, "fixture.verify");
}

#[test]
fn rc407_refuses_extra_authority_nonread_and_precancel_without_dispatch() {
    let root = Root::new();
    let harness = HarnessBuilder::local_embedded(&root.0)
        .unwrap()
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap()
        .build();
    let mut wider = options("fixture.txt");
    wider.capabilities = CapabilitySet::from_slice(&[Capability::FileRead, Capability::FileWrite]);
    let mut write = options("fixture.txt");
    write.pre_resolved_action.as_mut().unwrap().tool_id = "fs.write".into();
    let cancelled = CancellationToken::new();
    cancelled.cancel(CancelCause::User);
    for (opt, token) in [
        (wider, CancellationToken::new()),
        (write, CancellationToken::new()),
        (options("fixture.txt"), cancelled),
    ] {
        assert!(harness.run_verified_host_read(&opt, &token).is_err());
    }
}

struct DenyRead;
impl inbharat_harness_core::providers::PermissionProvider for DenyRead {
    fn authorize(
        &self,
        _: &str,
        _: Capability,
        _: &str,
    ) -> HarnessResult<inbharat_harness_core::providers::PermissionDecision> {
        Err(Failure::invalid("fixture.permission", "read denied"))
    }
}
#[test]
fn rc407_existing_permission_provider_can_deny_the_host_read() {
    let root = Root::new();
    let harness = HarnessBuilder::local_embedded(&root.0)
        .unwrap()
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap()
        .permission_provider(Arc::new(DenyRead))
        .build();
    let denied = harness.run_verified_host_read(&options("fixture.txt"), &CancellationToken::new());
    assert_eq!(denied.err().unwrap().operation, "fixture.permission");
}

struct StopAfterRead(CancellationToken);
impl VerificationProvider for StopAfterRead {
    fn verify(&self, _: &str, _: &Value, _: &Value) -> HarnessResult<()> {
        self.0.cancel(CancelCause::User);
        Ok(())
    }
}
#[test]
fn rc407_post_read_cancellation_does_not_release_a_receipt() {
    let root = Root::new();
    let token = CancellationToken::new();
    let harness = HarnessBuilder::local_embedded(&root.0)
        .unwrap()
        .register_tool(Arc::new(ReadFileTool::default()))
        .unwrap()
        .verification_provider(Arc::new(StopAfterRead(token.clone())))
        .build();
    let stopped = harness.run_verified_host_read(&options("fixture.txt"), &token);
    assert_eq!(
        stopped.err().unwrap().code,
        inbharat_harness_core::ErrorCode::Cancelled
    );
}
