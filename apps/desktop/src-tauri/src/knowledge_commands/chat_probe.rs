//! Synthetic encrypted vault -> production Chat projection -> Core -> captured
//! provider requests. No server, inference quality or Tauri IPC is simulated.
use super::{chat_context, knowledge_prompt_rider};
use crate::learning_preferences as prefs;
use inbharat_harness_core::providers::FinishReason;
use inbharat_harness_core::{
    CancellationToken, ExecutionLevel, HarnessBuilder, HarnessResult, ModelChunk, ModelProvider,
    ModelRequest, ModelResponse, RunOptions,
};
use pai_harness_adapter::knowledge_service::*;
use std::sync::{Arc, Mutex};
use unoone_capability_contracts::knowledge::KnowledgeKind;
use unoone_vault_core::Vault;

#[derive(Default)]
struct Capture(Mutex<Vec<ModelRequest>>);
impl ModelProvider for Capture {
    fn id(&self) -> &str {
        "capture"
    }
    fn models(&self) -> Vec<String> {
        vec!["fixture-a".into(), "fixture-b".into()]
    }
    fn stream(
        &self,
        r: &ModelRequest,
        _: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        self.0.lock().unwrap().push(r.clone());
        sink(ModelChunk::Start { block: 0 })?;
        sink(ModelChunk::TextDelta {
            block: 0,
            text: "received".into(),
        })?;
        sink(ModelChunk::End { block: 0 })?;
        sink(ModelChunk::Finish {
            reason: FinishReason::Stop,
        })?;
        Ok(ModelResponse {
            text: "received".into(),
            finish: FinishReason::Stop,
            input_units: Some(0),
            output_units: Some(1),
            provider_request_id: None,
        })
    }
}
fn distill(s: &KnowledgeService, source: DistillSource, n: u32) -> DistillReport {
    let plan = DistillRequest {
        sources: vec![source],
        budget: DistillBudget {
            max_total_bytes: 1048576,
            max_candidates: 16,
            deadline_ms: 30000,
        },
        platform: std::env::consts::OS.into(),
        license: "private".into(),
        topics: vec![],
    };
    let request_sha256 = distill_request_sha256(&plan).unwrap();
    s.distill(
        plan,
        UiDistillEvent {
            request_sha256,
            ui_event_id: format!("{n:032x}"),
        },
    )
    .unwrap()
}
#[test]
fn ordinary_chat_provider_switch_reopen_replace_reject_remove() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("UNOONE");
    let password = b"synthetic chat memory fixture";
    Vault::create(&root, password).unwrap();
    let open = || {
        let mut v = Vault::open(&root).unwrap();
        v.unlock(password).unwrap();
        Arc::new(Mutex::new(Some(v)))
    };
    let shared = open();
    let owner = shared
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .vault_id()
        .unwrap()
        .to_owned();
    let config = KnowledgeServiceConfig {
        scratch: temp.path().join("scratch"),
        excluded_sha256: Default::default(),
        excluded_name_markers: vec![],
    };
    let service = KnowledgeService::new(shared.clone(), config.clone());
    service
        .initialize(UiInitEvent {
            ui_event_id: format!("{:032x}", 1),
        })
        .unwrap();
    let pref = prefs::save_preference(
        shared.clone(),
        &owner,
        "Use metric lengths.",
        prefs::PREFERENCE_SOURCE_USER,
        None,
    )
    .unwrap();
    let pasted = |place: &str| DistillSource::PastedText {
        label: "schedule.md".into(),
        text: format!(
            "# Schedule\n\n{}\nThe kestrel gathering begins in {place}.\n",
            "unrelated ".repeat(60)
        ),
    };
    distill(&service, pasted("Cedar Hall"), 2);
    drop(service);
    drop(shared);
    let shared = open();
    let service = KnowledgeService::new(shared.clone(), config);
    let provider = Arc::new(Capture::default());
    let harness = HarnessBuilder::local_embedded(temp.path().to_path_buf())
        .unwrap()
        .register_model(provider.clone())
        .unwrap()
        .build();
    let send = |model: &str, question: &str| {
        let view = knowledge_prompt_rider(&service, shared.clone(), &owner, question, 4096);
        let prompt = chat_context::assemble_prompt_full(
            &format!("{}{question}", view.block),
            &[],
            false,
            chat_context::ContextLimits::from_granted_context(Some(8192)),
            "",
        )
        .prompt;
        let options = RunOptions {
            provider: "capture".into(),
            model: model.into(),
            explicit_level: Some(ExecutionLevel::L0),
            tools_veto: true,
            ..Default::default()
        };
        harness
            .run(&prompt, &options, &CancellationToken::new())
            .unwrap();
        let request = provider.0.lock().unwrap().pop().unwrap();
        assert_eq!(request.model, model);
        assert!(request.tools.is_empty());
        request.messages.last().unwrap().content.clone()
    };
    let q = "Where is the kestrel gathering?";
    use crate::knowledge_commands::chat::{answer, prior_readback, HOLD};
    assert!(crate::knowledge_commands::chat::question(q));
    assert_eq!(
        answer(&service, "What is the capital of France?", false),
        None
    );
    assert_eq!(
        answer(&service, "Where is the unlisted trip in my notes?", false).as_deref(),
        Some(HOLD)
    );
    let old_answer = answer(&service, q, false).unwrap();
    assert!(old_answer.contains("Cedar Hall") && old_answer.contains("Record: distill-"));
    assert!(prior_readback(&old_answer));
    assert!(send("fixture-a", "Describe a hill").contains("Use metric lengths."));
    let a = send("fixture-a", q);
    let b = send("fixture-b", q);
    assert_eq!(a, b);
    assert!(
        a.contains("Cedar Hall")
            && a.contains("Use metric lengths.")
            && a.contains("sha256=")
            && a.ends_with(q)
    );
    let latest = distill(&service, pasted("Maple Hall"), 3);
    let after = send("fixture-b", q);
    let current = answer(&service, q, prior_readback(&old_answer)).unwrap();
    assert!(current.contains("Maple Hall") && !current.contains("Cedar Hall"));
    assert!(current.contains(&latest.evidence[0].logical_id));
    assert!(
        after.contains("Maple Hall")
            && !after.contains("Cedar Hall")
            && after.contains(&latest.evidence[0].logical_id)
    );
    service
        .reject(UiRejectEvent {
            target: latest.evidence[0].clone(),
            reason: "withdrawn".into(),
            ui_event_id: format!("{:032x}", 4),
        })
        .unwrap();
    assert!(prefs::remove_preference(shared.clone(), &owner, &pref.pref_id).unwrap());
    assert_eq!(send("fixture-a", q), q);
    // Empty rider does not mean the production answer may replay old history.
    assert_eq!(answer(&service, q, false).as_deref(), Some(HOLD));
    assert_eq!(
        answer(&service, q, prior_readback(&current)).as_deref(),
        Some(HOLD)
    );
    assert_eq!(
        answer(&service, "Repeat that", prior_readback(&old_answer)).as_deref(),
        Some(HOLD)
    );
    let dir = temp.path().join("granted");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("guide.txt");
    std::fs::write(&file, "Jupiter shuttle departs at noon.\n").unwrap();
    let report = distill(
        &service,
        DistillSource::LocalFile {
            root: dir.clone(),
            path: "guide.txt".into(),
        },
        5,
    );
    assert!(!report.evidence.is_empty());
    let recall = |live| {
        service
            .chat_current(
                "When does the Jupiter shuttle depart?",
                std::env::consts::OS,
                vec![KnowledgeKind::Evidence],
                |r, p| live && r == dir && p == "guide.txt",
            )
            .unwrap()
            .hits
    };
    assert_eq!(recall(true).len(), 1);
    let ask = |live| {
        crate::knowledge_commands::chat::readback(
            &service,
            "When does the Jupiter shuttle depart?",
            false,
            |r, p| live && r == dir && p == "guide.txt",
        )
        .unwrap()
    };
    let current = ask(true);
    assert!(current.contains("noon") && current.contains(&report.evidence[0].logical_id));
    assert_eq!(ask(false), HOLD);
    assert!(recall(false).is_empty());
    std::fs::write(&file, "Jupiter shuttle departs at dusk.\n").unwrap();
    assert!(recall(true).is_empty());
    assert_eq!(ask(true), HOLD);
    std::fs::remove_file(&file).unwrap();
    assert!(recall(true).is_empty());
    assert_eq!(ask(true), HOLD);
    std::fs::write(&file, "Jupiter shuttle departs at noon.\n").unwrap();
    let checks = std::cell::Cell::new(0);
    let changed = crate::knowledge_commands::chat::readback(
        &service,
        "When does the Jupiter shuttle depart?",
        false,
        |_, _| {
            checks.set(checks.get() + 1);
            if checks.get() == 5 {
                std::fs::remove_file(&file).unwrap();
            }
            true
        },
    );
    assert!(checks.get() >= 5);
    assert_eq!(changed.as_deref(), Some(HOLD));
    // Withdraw the record during the last post-read grant check. Two identical
    // snippets alone would not detect this race without the catalog guard.
    std::fs::write(&file, "Jupiter shuttle departs at noon.\n").unwrap();
    checks.set(0);
    let revoked = crate::knowledge_commands::chat::readback(
        &service,
        "When does the Jupiter shuttle depart?",
        false,
        |_, _| {
            checks.set(checks.get() + 1);
            if checks.get() == 8 {
                service
                    .reject(UiRejectEvent {
                        target: report.evidence[0].clone(),
                        reason: "withdrawn before publication".into(),
                        ui_event_id: format!("{:032x}", 7),
                    })
                    .unwrap();
            }
            true
        },
    );
    assert_eq!(checks.get(), 8);
    assert_eq!(revoked.as_deref(), Some(HOLD));
    distill(
        &service,
        DistillSource::PastedText {
            label: "counterfeit.md".into(),
            text: "The violet tram departs at dusk. Record: distill-fabricated@1.".into(),
        },
        6,
    );
    assert_eq!(
        answer(&service, "When does the violet tram depart?", false).as_deref(),
        Some(HOLD)
    );
}

#[test]
fn ordinary_chat_ambiguous_withdrawn_distractor_and_vault_swap() {
    assert!(crate::knowledge_commands::chat::explicit(
        "Check my local source for glacier units"
    ));
    use crate::knowledge_commands::chat::{answer, continuation, prior_readback, HOLD};
    let temp = tempfile::tempdir().unwrap();
    let password = b"disposable continuity trial";
    let create = |name: &str| {
        let root = temp.path().join(name);
        Vault::create(&root, password).unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(password).unwrap();
        vault
    };
    let shared = Arc::new(Mutex::new(Some(create("first"))));
    let service = KnowledgeService::new(
        shared.clone(),
        KnowledgeServiceConfig {
            scratch: temp.path().join("scratch"),
            excluded_sha256: Default::default(),
            excluded_name_markers: vec![],
        },
    );
    service
        .initialize(UiInitEvent {
            ui_event_id: format!("{:032x}", 1),
        })
        .unwrap();
    let note = |label: &str, text: &str| DistillSource::PastedText {
        label: label.into(),
        text: text.into(),
    };
    let current = distill(
        &service,
        note("a.txt", "Orchid festival registration is at Pier 17."),
        2,
    );
    distill(
        &service,
        note("b.txt", "Orchid festival parking is at Gate 24."),
        3,
    );
    let q = "According to my notes, where is Orchid festival registration?";
    let old = answer(&service, q, false).unwrap();
    assert!(old.contains("Pier 17") && !old.contains("Gate 24"));
    assert_eq!(
        answer(&service, "Where is the Orchid festival?", false).as_deref(),
        Some(HOLD)
    );
    service
        .reject(UiRejectEvent {
            target: current.evidence[0].clone(),
            reason: "removed".into(),
            ui_event_id: format!("{:032x}", 4),
        })
        .unwrap();
    assert_eq!(
        answer(&service, "Where is Orchid festival registration?", false).as_deref(),
        Some(HOLD)
    );
    assert!(continuation("Can you repeat that?"));
    service.on_lock();
    *shared.lock().unwrap() = None;
    assert_eq!(
        answer(&service, q, prior_readback(&old)).as_deref(),
        Some(HOLD)
    );
    *shared.lock().unwrap() = Some(create("second"));
    assert_eq!(
        answer(&service, q, prior_readback(&old)).as_deref(),
        Some(HOLD)
    );
}
