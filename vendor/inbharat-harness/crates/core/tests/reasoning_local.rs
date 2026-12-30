//! This path has neither a model provider nor a tool registry to fall back to.
use inbharat_harness_core::{
    CancellationToken, ExecutionLevel, HarnessBuilder, HarnessResult, RunOptions, Session,
};

#[test]
fn local_reasoning_requires_the_checked_lane() -> HarnessResult<()> {
    let harness = HarnessBuilder::local_embedded(".")?.build();
    let mut options = RunOptions {
        explicit_level: Some(ExecutionLevel::L0),
        tools_veto: true,
        ..RunOptions::default()
    };
    let cancel = CancellationToken::new();
    for n in 2..8 {
        let question = format!(
            "How many integers from 1 through {} divisible by {n}?",
            n * n + 1
        );
        let mut session = Session::in_memory()?;
        let result = harness.run_local_value(&mut session, &question, None, &options, &cancel)?;
        assert_eq!(result.output, n.to_string());
        assert_eq!(result.tool_calls, 0);
        assert_eq!(result.steps, 1);
        assert!(
            harness
                .run_local_value(
                    &mut session,
                    &format!("{question} Unless otherwise specified."),
                    None,
                    &options,
                    &cancel
                )
                .is_err()
        );
    }
    options.tools_veto = false;
    assert!(
        harness
            .run_local_value(
                &mut Session::in_memory()?,
                "What is 14 mod 5?",
                None,
                &options,
                &cancel
            )
            .is_err()
    );
    Ok(())
}
