use super::*;
use inbharat_harness_core::providers::{MemoryRecord, MemoryScope};
use serde_json::json;

fn run(n: usize) -> MemoryRecord {
    MemoryRecord {
        id:format!("run-trail-private-{n}"), scope: MemoryScope::Project, namespace:"private-vault".into(),
        attributes: std::collections::BTreeMap::from([
            ("kind".into(),"agent_run_trail".into()),("status".into(),"completed".into()),("conversation".into(),"private-thread".into()),
        ]),
        content: json!({"kind":"agent_run_trail", "status":"completed", "conversationId":"private-thread",
            "request":format!("open browser and fill form private-client {n}"), "failure":null, "toolCalls":2,
            "model":"private-model", "output":"private-answer", "trail":[
                {"phase":"call","tool":"browser.act","detail":"private-path"},
                {"phase":"result","tool":"browser.act","detail":"Observed: private-state"},
                {"phase":"call","tool":"browser.act","detail":"private-action"},
                {"phase":"result","tool":"browser.act","detail":"Observed: private-effect"},
                {"phase":"host","tool":"surface07","detail":"verified"}
            ]}).to_string(),
    }
}

#[test]
fn autoskill_observed_requires_host_and_consistent_evidence() {
    let runs = [run(0), run(1), run(2)];
    let draft = build_auto_skill_candidates(&runs).pop().unwrap();
    assert!(!serde_json::to_string(&draft).unwrap().contains("private-"));
    assert!(draft.content.contains("Repeated tool use"));
    assert_eq!(draft.skill_key, imported_skill_key_v2(&draft));
    for variant in [
        "held",
        "no-host",
        "count",
        "failure",
        "pending",
        "private-tool",
        "non-surface",
        "case",
        "namespace",
        "id",
        "status",
    ] {
        let mut test = runs.clone();
        let last = &mut test[2];
        let mut body: serde_json::Value = serde_json::from_str(&last.content).unwrap();
        match variant {
            "held" => body["trail"][4]["detail"] = json!("held"),
            "no-host" => {
                body["trail"].as_array_mut().unwrap().pop();
            }
            "count" => body["toolCalls"] = json!(3),
            "failure" => body["failure"] = json!("error"),
            "pending" => body["trail"][1]["detail"] = json!("Pending readback"),
            "private-tool" => {
                for i in 0..2 {
                    body["trail"][i]["tool"] = json!("private-client.open");
                }
            }
            "non-surface" => {
                for i in 0..4 {
                    body["trail"][i]["tool"] = json!("fs.read");
                    body["trail"][i]["detail"] = json!("Done: ok");
                }
            }
            "case" => body["request"] = json!("OPEN  browser AND fill form private-client 1"),
            "namespace" => last.namespace = "another".into(),
            "id" => last.id = run(0).id,
            "status" => {
                last.attributes.insert("status".into(), "failed".into());
            }
            _ => unreachable!(),
        }
        last.content = body.to_string();
        assert!(
            verified_discovery_run(last).is_none()
                || matches!(variant, "case" | "id" | "namespace"),
            "{variant}"
        );
        assert!(build_auto_skill_candidates(&test).is_empty(), "{variant}");
    }
}

#[test]
fn autoskill_refines_once_and_never_carries_approval() {
    let mut runs: Vec<_> = (0..8).map(run).collect();
    let first = build_auto_skill_candidates(&runs[..3]).pop().unwrap();
    assert_eq!(
        first.skill_key,
        build_auto_skill_candidates(&runs[..5])[0].skill_key
    );
    let refined = build_auto_skill_candidates(&runs[..6]).pop().unwrap();
    assert_eq!(first.catalog_id, refined.catalog_id);
    assert_ne!(first.skill_key, refined.skill_key);
    assert_eq!(refined.source_run_count, 6);
    assert!(refined.content.contains("Review refinement"));
    runs.reverse();
    let again = build_auto_skill_candidates(&runs).pop().unwrap();
    assert_eq!(refined.bundle_sha256, again.bundle_sha256);
    assert_eq!(refined.skill_key, again.skill_key);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("UNOONE");
    Vault::create(&root, b"discovery-test-pw").unwrap();
    let mut vault = Vault::open(&root).unwrap();
    vault.unlock(b"discovery-test-pw").unwrap();
    assert_eq!(
        save_auto_skill_candidates(&mut vault, &root, &[first.clone(), first.clone()]).unwrap(),
        1
    );
    let approved = approve_imported_skill_from_vault(&mut vault, &root, &first.skill_key).unwrap();
    assert!(save_auto_skill_candidates(&mut vault, &root, &[approved]).is_err());
    let mut changed = refined.clone();
    changed.content.push_str("private-data");
    changed.content_sha256 = sha256_hex(changed.content.as_bytes());
    changed.skill_key = imported_skill_key_v2(&changed);
    assert!(save_auto_skill_candidates(&mut vault, &root, &[changed]).is_err());
    assert_eq!(
        save_auto_skill_candidates(&mut vault, &root, &[refined.clone(), again]).unwrap(),
        1
    );
    assert_eq!(
        save_auto_skill_candidates(&mut vault, &root, &[first.clone(), refined.clone()]).unwrap(),
        0
    );
    let stored = load_imported_skills_from_vault(&root, &vault);
    assert!(stored
        .iter()
        .any(|s| s.skill_key == first.skill_key && s.status == IMPORTED_SKILL_APPROVED));
    assert!(stored.iter().any(|s| s.skill_key == refined.skill_key
        && s.status == IMPORTED_SKILL_CANDIDATE
        && s.approval_sha256.is_none()));
}

fn file_run(n: usize, export: bool) -> MemoryRecord {
    let mut r = run(n);
    let mut body: serde_json::Value = serde_json::from_str(&r.content).unwrap();
    let mut calls = if export {
        vec!["mail.labels", "calendar.events"]
    } else {
        vec![]
    };
    calls.extend(["fs.write", "fs.read"]);
    let mut steps = vec![];
    for id in &calls {
        steps.push(json!({"phase":"call","tool":id,"detail":"private-command"}));
        steps.push(json!({"phase":"result","tool":id,"detail":"Done: private-bytes"}));
    }
    let kind = if export { "export09" } else { "file09" };
    steps.push(json!({"phase":"host","tool":kind,"detail":"verified"}));
    body["trail"] = json!(steps);
    body["toolCalls"] = json!(calls.len());
    body["request"] = json!(if export {
        format!("Export skills: Mailbox + Week | labels + events -> private-{n}.txt")
    } else {
        format!("Write \"private-{n}\" to test.txt")
    });
    r.content = body.to_string();
    r
}

#[test]
fn file_discovery_rejects_transport_wrong_source_and_unbound_revisions() {
    for export in [false, true] {
        let runs: Vec<_> = (0..6).map(|n| file_run(n, export)).collect();
        let first = build_auto_skill_candidates(&runs[..3]).pop().unwrap();
        assert_eq!(first.version, FILE_DRAFT_VERSION);
        assert!(first.content.contains("separate read"));
        assert!(!serde_json::to_string(&first).unwrap().contains("private-"));
        assert!(!legacy_surface_draft(&first));
        let refined = build_auto_skill_candidates(&runs).pop().unwrap();
        assert_eq!(refined.version, FILE_REFINED_VERSION);
        assert_eq!(refined.catalog_id, first.catalog_id);
        assert!(refined.approval_sha256.is_none());
        let mut legacy = first.clone();
        legacy.version = "0.2.0".into();
        assert!(legacy_surface_draft(&legacy));
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        let pin = b"disposable-skill-test";
        Vault::create(&root, pin).unwrap();
        let mut v = Vault::open(&root).unwrap();
        v.unlock(pin).unwrap();
        assert_eq!(
            save_auto_skill_candidates(&mut v, &root, &[first.clone()]).unwrap(),
            1
        );
        let approved = approve_imported_skill_from_vault(&mut v, &root, &first.skill_key).unwrap();
        assert!(!imported_skill_missing_observed_tools(&approved, &["fs.write".into()]).is_empty());
        assert_eq!(
            save_auto_skill_candidates(&mut v, &root, &[refined]).unwrap(),
            1
        );
        for variant in ["wrong-kind", "wrong-tool", "duplicate", "missing", "failed"] {
            let mut bad = runs[..3].to_vec();
            let mut body: serde_json::Value = serde_json::from_str(&bad[2].content).unwrap();
            let last = body["trail"].as_array().unwrap().len() - 1;
            match variant {
                "wrong-kind" => body["trail"][last]["tool"] = json!("surface07"),
                "wrong-tool" => {
                    for i in 0..2 {
                        body["trail"][i]["tool"] = json!("process.run")
                    }
                }
                "duplicate" => {
                    body["request"] = serde_json::from_str::<serde_json::Value>(&bad[1].content)
                        .unwrap()["request"]
                        .clone()
                }
                "missing" => {
                    body["trail"].as_array_mut().unwrap().pop();
                }
                _ => body["trail"][last - 1]["detail"] = json!("Pending readback"),
            }
            bad[2].content = body.to_string();
            assert!(build_auto_skill_candidates(&bad).is_empty(), "{variant}");
        }
    }
}
