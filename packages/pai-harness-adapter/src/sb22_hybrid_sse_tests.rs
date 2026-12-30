// Included inside transcript_tests to use the existing loopback SSE server.
mod hybrid_sse {
    use super::*;
    use inbharat_harness_core::{
        providers::HybridStage,
        runtime::{StructuredRunAuthorizer, StructuredRunScope},
        tool_exchange::{StructuredReply, StructuredToolHistory},
        tools::ReadFileTool,
        Capability, CapabilitySet, EventData, ExecutionLevel, HarnessBuilder, RunOptions, Session,
        TrajectoryMode,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    };
    struct Cloud {
        calls: AtomicUsize,
        tap: Arc<Mutex<Vec<String>>>,
        deny: bool,
    }
    impl StructuredRunAuthorizer for Cloud {
        fn authorize(&self, _: &StructuredRunScope) -> HarnessResult<()> {
            Ok(())
        }
    }
    impl ModelProvider for Cloud {
        fn id(&self) -> &str {
            "fixture-cloud"
        }
        fn models(&self) -> Vec<String> {
            vec!["remote".into()]
        }
        fn stream(
            &self,
            _: &ModelRequest,
            _: &CancellationToken,
            _: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
        ) -> HarnessResult<ModelResponse> {
            panic!("legacy")
        }
        fn structured_tool_exchange(&self) -> bool {
            true
        }
        fn stream_structured(
            &self,
            r: &ModelRequest,
            _: &StructuredToolHistory,
            _: &CancellationToken,
            sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
        ) -> HarnessResult<StructuredReply> {
            assert_eq!(self.calls.fetch_add(1, Ordering::SeqCst), 0);
            assert!(
                self.tap.lock().unwrap().is_empty(),
                "Local token emitter leaked before Cloud admission"
            );
            assert!(r.messages.iter().all(|m| !m.content.contains("UNRELEASED")));
            if self.deny {
                return Err(Failure::invalid("fixture.denied", "not admitted"));
            }
            sink(ModelChunk::TextDelta {
                block: 0,
                text: "Cloud only".into(),
            })?;
            Ok(StructuredReply {
                response: ModelResponse {
                    text: "Cloud only".into(),
                    finish: FinishReason::Stop,
                    input_units: None,
                    output_units: None,
                    provider_request_id: None,
                },
                identities: vec![],
            })
        }
    }
    const LENGTH:&str=concat!("data: {\"choices\":[{\"delta\":{\"content\":\"UNRELEASED\"}}]}\n\n","data: {\"choices\":[{\"delta\":{\"content\":\" text\"},\"finish_reason\":\"length\"}]}\n\n","data: [DONE]\n\n");
    const STOP: &str = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Local\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\" final\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    fn check(wrapped: bool, success: bool, deny: bool, tapped: bool) {
        let (port, rx) = capture_sse_server(if success { STOP } else { LENGTH });
        let tap = Arc::new(Mutex::new(Vec::new()));
        let record = tap.clone();
        let adapter = PaiLlamaLocalProvider::new("test-model", port)
            .unwrap()
            .with_token_emitter(Arc::new(move |s| {
                if tapped {
                    record.lock().unwrap().push(s.to_owned())
                }
            }));
        let local: Arc<dyn ModelProvider> = if wrapped {
            Arc::new(crate::smartbridge::LocalGateway(adapter))
        } else {
            Arc::new(adapter)
        };
        let cloud = Arc::new(Cloud {
            calls: AtomicUsize::new(0),
            tap: tap.clone(),
            deny,
        });
        let stage =
            Arc::new(HybridStage::new(local, "test-model", cloud.clone(), "remote").unwrap());
        let harness = HarnessBuilder::local_embedded(std::env::temp_dir())
            .unwrap()
            .register_model(stage)
            .unwrap()
            .register_tool(Arc::new(ReadFileTool::default()))
            .unwrap()
            .build();
        let opts = RunOptions {
            provider: HybridStage::ID.into(),
            model: "remote".into(),
            trajectory: TrajectoryMode::Diagnostic,
            explicit_level: Some(ExecutionLevel::L2),
            native_tool_calls_only: true,
            capabilities: CapabilitySet::from_slice(&[Capability::Model, Capability::FileRead]),
            ..Default::default()
        };
        let mut session = Session::in_memory().unwrap();
        let p = "Explain the document";
        let binding = harness.bind_structured_run(&session, p, p, &opts).unwrap();
        let out = harness.run_structured_in_session(
            &mut session,
            p,
            &opts,
            &CancellationToken::new(),
            binding,
            cloud.as_ref(),
        );
        let sent: JsonValue =
            serde_json::from_str(&rx.recv_timeout(Duration::from_secs(2)).unwrap()).unwrap();
        assert_eq!(sent["stream"], true);
        assert!(!sent["tools"].as_array().unwrap().is_empty());
        let chunks: Vec<_> = session
            .events()
            .iter()
            .filter_map(|e| {
                if let EventData::ModelChunk { kind, data, .. } = &e.data {
                    Some((kind.as_str(), data.as_str()))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(cloud.calls.load(Ordering::SeqCst), usize::from(!success));
        if success {
            assert_eq!(out.unwrap().output, "Local final");
            assert_eq!(*tap.lock().unwrap(), vec!["Local final".to_string()]);
            assert_eq!(chunks.iter().filter(|(k, _)| *k == "text_delta").count(), 2);
        } else {
            assert!(tap.lock().unwrap().is_empty());
            if deny {
                assert!(out.is_err());
                assert!(chunks.is_empty());
            } else {
                assert_eq!(out.unwrap().output, "Cloud only");
                assert_eq!(chunks, vec![("text_delta", "0:Cloud only")]);
            }
        }
    }
    #[test]
    fn separate_token_tap_is_quiet_during_handoff() {
        check(true, false, false, true)
    }
    #[test]
    fn no_local_diagnostic_chunks_survive_handoff() {
        check(false, false, false, false)
    }
    #[test]
    fn denied_cloud_never_releases_partial_local() {
        check(true, false, true, true)
    }
    #[test]
    fn accepted_local_sse_reaches_both_paths_once() {
        check(true, true, false, true);
        check(false, true, false, true)
    }
}
