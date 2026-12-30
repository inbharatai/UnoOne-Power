//! No external service or real key. Actual session, dispatch, tool, files, receipts,
//! memory, vault, adapter HTTP and decoding. Only the model endpoints are fixtures.
use super::*;
use inbharat_harness_core::providers::{
    ConfirmationOutcome, ConfirmationProvider, ConfirmationRequest, LocalFenceSandboxProvider,
    PermissionDecision, PermissionProvider,
};
use inbharat_harness_core::{
    Capability, CapabilitySet, ExecutionLevel, HarnessBuilder, LocalExecutionBroker, MemoryOptions,
    MemoryProvider, MemoryRecord, MemoryScope, RootedFs, RunOptions, Session,
};
use pai_harness_adapter::{
    PaiLlamaLocalProvider, PaiVaultMemoryProvider, PaiVaultMemoryProviderConfig,
};
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use unoone_vault_core::Vault;
use wire::VaultBinding;

#[test]
fn focused_one_write_without_priced_policy() {
    let dir = tempfile::tempdir().unwrap();
    let shared = vault(dir.path());
    let v = store::settings(&shared, store::Request::View).unwrap();
    let selected = store::provision(
        &shared,
        &v,
        Provider::Openrouter,
        None::<&str>,
        &mut [b'X'; 32],
        || Ok(()),
    )
    .unwrap();
    let scope = store::setup_snapshot(&selected.vault_id, 7, selected.revision);
    let req = || store::Request::UseInChat {
        mode: Mode::Cloud,
        provider: Provider::Openrouter,
        model: "fixture-cloud".into(),
        auto_handoff: false,
        tool_support: None,
        listing_id: "synthetic".into(),
        acknowledge_uncertain: false,
    };
    assert!(
        store::settings_checked(&shared, req(), 7, Some(&scope), || Err(
            "stale listing".into()
        ))
        .is_err()
    );
    let enabled = store::settings_checked(&shared, req(), 7, Some(&scope), || Ok(())).unwrap();
    assert!(enabled.manual_unpriced_authorized && !enabled.authorized && !enabled.dispatch_enabled);
    assert_eq!(enabled.revision, selected.revision + 1);
    assert_eq!(
        (enabled.limit_micro, enabled.held_micro, enabled.spent_micro),
        (0, 0, 0)
    );
    assert!(store::settings_checked(&shared, req(), 7, Some(&scope), || Ok(())).is_err());
}
#[test]
fn ollama_cloud_vault_reopen_replace_and_revoke() {
    let d = tempfile::tempdir().unwrap();
    let shared = vault(d.path());
    let provider = Provider::OllamaCloud;
    let view = || store::settings(&shared, store::Request::View).unwrap();
    let snapshot = |v: &View| store::setup_snapshot(&v.vault_id, 7, v.revision);
    let mut fixture = [b'X'; 32];
    let saved = store::provision(
        &shared,
        &view(),
        provider,
        None::<&str>,
        &mut fixture,
        || Ok(()),
    )
    .unwrap();
    assert_eq!(fixture, [0; 32]);
    assert!(saved.mode == Mode::Local && !saved.manual_unpriced_authorized && !saved.authorized);
    let scope = snapshot(&saved);
    assert!(store::discovery_input(&shared, Provider::Ollama, 7, &scope)
        .unwrap()
        .2
        .is_none());
    let enable = || store::Request::UseInChat {
        mode: Mode::Cloud,
        provider,
        model: "fixture:32b".into(),
        auto_handoff: false,
        tool_support: None,
        listing_id: "offline-fixture".into(),
        acknowledge_uncertain: false,
    };
    let enabled = store::settings_checked(&shared, enable(), 7, Some(&scope), || Ok(())).unwrap();
    let task = || store::BillingScope {
        task: "hosted-fixture",
        sibling: None,
    };
    let p = wire::Prepared::new(provider.target(), &enabled.model, "one message", 64).unwrap();
    let binding = store::reserve_manual_linked(&shared, &enabled, task(), "one", &p).unwrap();
    assert!(binding.credential(wire::Target::OllamaLocal).is_err());
    assert!(binding.credential(wire::Target::OpenRouter).is_err());
    assert!(binding
        .credential(provider.target())
        .unwrap()
        .is_sensitive());
    binding.record_manual_usage(Some(13), Some(4)).unwrap();
    assert!(binding.record_manual_usage(Some(13), Some(4)).is_err());
    shared.lock().unwrap().as_mut().unwrap().lock().unwrap();
    let mut reopened = Vault::open(&d.path().join("test-vault")).unwrap();
    reopened.unlock(b"synthetic-test-only-vault").unwrap();
    *shared.lock().unwrap() = Some(reopened);
    let after = view();
    assert!(after.connected.contains(&provider));
    assert_eq!(
        (
            after.manual_input_tokens_used,
            after.manual_output_tokens_used
        ),
        (13, 4)
    );
    assert!(store::can_reserve_manual(&shared, &after, task(), "one", &p).is_err());
    let mut replacement = [b'Y'; 32];
    let changed = store::provision(
        &shared,
        &after,
        provider,
        None::<&str>,
        &mut replacement,
        || Ok(()),
    )
    .unwrap();
    assert_eq!(replacement, [0; 32]);
    assert!(!changed.manual_unpriced_authorized && changed.model.is_empty());
    assert!(store::discovery_input(&shared, provider, 7, &snapshot(&after)).is_err());
    let revoked = store::settings(&shared, store::Request::Revoke { provider }).unwrap();
    assert!(revoked.mode == Mode::Cloud && !revoked.connected.contains(&provider));
    assert!(store::discovery_input(&shared, provider, 7, &snapshot(&revoked)).is_err());
}
#[test]
fn d17_snapshot_and_local_discovery_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let shared = vault(dir.path());
    let v = store::settings(&shared, store::Request::View).unwrap();
    let expected = store::setup_snapshot(&v.vault_id, 7, v.revision);
    assert!(store::discovery_input(&shared, Provider::Ollama, 8, &expected).is_err());
    let (id, rev, local) = store::discovery_input(&shared, Provider::Ollama, 7, &expected).unwrap();
    assert!(id == v.vault_id && rev == v.revision && local.is_none());
    for p in [
        Provider::Ollama,
        Provider::Lmstudio,
        Provider::Mistral,
        Provider::Groq,
        Provider::Mistral,
    ] {
        assert!(store::validate_connection(p, None).is_err());
    }
    for p in [
        Provider::Openrouter,
        Provider::Sarvam,
        Provider::Openrouter,
        Provider::OllamaCloud,
    ] {
        assert!(store::validate_connection(p, None).is_ok());
        assert!(store::discovery_input(&shared, p, 7, &expected).is_err());
    }
}
#[test]
fn byok_key_first_cannot_dispatch_or_authorize_an_empty_model() {
    let dir = tempfile::tempdir().unwrap();
    let shared = vault(dir.path());
    let initial = store::settings(&shared, store::Request::View).unwrap();
    let req = serde_json::from_value(json!({"action":"connect", "provider":"sarvam"})).unwrap();
    let store::Request::Connect { provider, model } = req else {
        panic!("expected native setup")
    };
    assert!(model.is_none());
    for stale in [
        store::setup_snapshot("different-vault", 7, initial.revision),
        store::setup_snapshot(&initial.vault_id, 6, initial.revision),
        store::setup_snapshot(&initial.vault_id, 7, initial.revision + 1),
    ] {
        assert!(
            store::settings_checked(&shared, store::Request::View, 7, Some(&stale), || Ok(()))
                .is_err()
        );
    }
    let current = store::setup_snapshot(&initial.vault_id, 7, initial.revision);
    assert!(
        store::settings_checked(&shared, store::Request::View, 7, Some(&current), || Ok(()))
            .is_ok()
    );
    let mut fixture = [b'X'; 32];
    let saved = store::provision(
        &shared,
        &initial,
        provider,
        model.as_deref(),
        &mut fixture,
        || Ok(()),
    )
    .unwrap();
    assert_eq!(fixture, [0; 32]);
    assert!(saved.configured && saved.model.is_empty() && saved.mode == Mode::Local);
    assert!(!saved.authorized && !saved.dispatch_enabled && !saved.manual_unpriced_authorized);
    let enable = store::Request::ManualUnpriced {
        expected_revision: saved.revision,
        provider,
        model: String::new(),
        authorized: true,
        input_bytes_limit: 8192,
        input_token_limit: 2048,
        output_token_limit: 512,
        request_limit: 3,
        acknowledge_uncertain: false,
    };
    assert!(store::settings_checked(&shared, enable, 7, None, || Ok(()))
        .err()
        .is_some_and(|e| e.contains("Reload before authorizing")));
    assert!(store::validate_connection(Provider::Ollama, None).is_err());
    assert!(store::validate_connection(provider, Some("")).is_err());
    assert!(store::settings(
        &shared,
        serde_json::from_value(json!({"action":"configure",
        "mode":"cloud", "provider":"sarvam", "model":"", "authorized":false, "limit_micro":0}))
        .unwrap()
    )
    .is_err());
    assert_eq!(
        store::settings(&shared, store::Request::View)
            .unwrap()
            .revision,
        saved.revision
    );
}

#[test]
fn byok_connection_without_tariff_is_saved_without_cloud_consent() {
    store::tariff::TEST_ROWS.with(|rows| rows.set(Some("")));
    let dir = tempfile::tempdir().unwrap();
    let shared = vault(dir.path());
    let initial = store::settings(&shared, store::Request::View).unwrap();
    let mut key = [b'Z'; 32];
    let saved = store::provision(
        &shared,
        &initial,
        Provider::Sarvam,
        "fixture-new",
        &mut key,
        || Ok(()),
    )
    .unwrap();
    assert_eq!(key, [0; 32]);
    assert_eq!(
        (saved.provider, saved.model.as_str(), saved.mode),
        (Provider::Sarvam, "fixture-new", Mode::Local)
    );
    assert!(saved.configured && saved.catalog.is_empty());
    assert!(!saved.authorized && !saved.dispatch_enabled && !saved.manual_unpriced_authorized);
    assert_eq!(
        (saved.limit_micro, saved.held_micro, saved.spent_micro),
        (0, 0, 0)
    );
    assert!(store::provision(
        &shared,
        &initial,
        Provider::Sarvam,
        "fixture-new",
        &mut [b'Y'; 32],
        || Ok(())
    )
    .is_err());
    for (provider, model) in [
        (Provider::Ollama, "fixture-new"),
        (Provider::Sarvam, ""),
        (Provider::Sarvam, "../bad"),
    ] {
        assert!(
            store::provision(&shared, &saved, provider, model, &mut [b'Y'; 32], || Ok(())).is_err()
        );
    }
    let mut revoked = [b'Y'; 32];
    assert!(store::provision(
        &shared,
        &saved,
        Provider::Sarvam,
        "fixture-new",
        &mut revoked,
        || Err("epoch changed".into())
    )
    .is_err());
    assert_eq!(revoked, [0; 32]);
    assert_eq!(
        store::settings(&shared, store::Request::View)
            .unwrap()
            .revision,
        saved.revision
    );
    for field in ["key", "authorized", "limit_micro"] {
        let request =
            json!({"action":"connect", "provider":"sarvam", "model":"fixture-new", (field):true});
        assert!(serde_json::from_value::<store::Request>(request).is_err());
    }
    store::settings(
        &shared,
        store::Request::Configure {
            mode: Mode::Local,
            permission: store::Permission::AskFirst,
            provider: Provider::Sarvam,
            model: String::new(),
            authorized: false,
            limit_micro: 0,
            assist_extended: false,
            assist_workflows: false,
            additional: vec![],
        },
    )
    .unwrap();
    assert_eq!(
        store::settings(&shared, store::Request::View)
            .unwrap()
            .model,
        "fixture-new"
    );
    store::tariff::TEST_ROWS.with(|rows| rows.set(None));
}
struct Allowed;
impl PermissionProvider for Allowed {
    fn authorize(&self, _: &str, _: Capability, _: &str) -> HarnessResult<PermissionDecision> {
        Ok(PermissionDecision::Allow)
    }
}
impl ConfirmationProvider for Allowed {
    fn confirm(&self, _: &ConfirmationRequest) -> HarnessResult<ConfirmationOutcome> {
        Ok(ConfirmationOutcome::AllowedOnce)
    }
}
fn vault(d: &std::path::Path) -> Shared {
    let path = d.join("test-vault");
    Vault::create(&path, b"synthetic-test-only-vault").unwrap();
    let mut v = Vault::open(&path).unwrap();
    v.unlock(b"synthetic-test-only-vault").unwrap();
    Arc::new(Mutex::new(Some(v)))
}
fn configure(v: &Shared, mode: Mode) -> View {
    store::settings(
        v,
        store::Request::Configure {
            permission: store::Permission::Auto,
            mode,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            authorized: true,
            limit_micro: 100,
            assist_workflows: false,
            assist_extended: false,
            additional: vec![],
        },
    )
    .unwrap()
}
fn setup(v: &Shared) -> View {
    let first = configure(v, Mode::Hybrid);
    let mut fake = vec![b'X'; 32];
    let installed = store::provision(
        v,
        &first,
        Provider::Openrouter,
        "fixture-cloud",
        &mut fake,
        || Ok(()),
    )
    .unwrap();
    assert!(fake.iter().all(|&x| x == 0));
    assert!(!installed.authorized && installed.configured);
    configure(v, Mode::Hybrid)
}
fn payload() -> wire::Prepared {
    wire::Prepared::new(
        wire::Target::OpenRouter,
        "fixture-cloud",
        "Suggest a heading",
        32,
    )
    .unwrap()
}
#[test]
fn persistent_concurrent_budget_and_revocation() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let view = setup(&v);
    assert!(!view.dispatch_enabled);
    let mut bad = vec![10; 15];
    assert!(store::provision(
        &v,
        &view,
        Provider::Openrouter,
        "fixture-cloud",
        &mut bad,
        || Ok(())
    )
    .is_err());
    assert!(bad.iter().all(|&n| n == 0));
    assert!(!serde_json::to_string(&view).unwrap().contains("credential"));
    let mut guard = v.lock().unwrap();
    let live = guard.as_mut().unwrap();
    let (_, inner) = live.read_record(store::ID).unwrap();
    assert!(serde_json::from_slice::<serde_json::Value>(&inner).is_err());
    live.lock().unwrap();
    drop(guard);
    assert!(store::settings(&v, store::Request::View).is_err());
    let mut reopened = Vault::open(&d.path().join("test-vault")).unwrap();
    reopened.unlock(b"synthetic-test-only-vault").unwrap();
    *v.lock().unwrap() = Some(reopened);
    let saved = store::settings(&v, store::Request::View).unwrap();
    assert!(saved.authorized && saved.configured);
    assert!(store::reserve(&v, &saved, "t", "1", &payload(), None, 90).is_err());
    assert!(store::reserve(&v, &saved, "t", "1", &payload(), Some(91), 90).is_err());
    let handles: Vec<_> = (0..6)
        .map(|i| {
            let v = v.clone();
            let saved = saved.clone();
            std::thread::spawn(move || {
                store::reserve(
                    &v,
                    &saved,
                    &format!("task{i}"),
                    "a",
                    &payload(),
                    Some(60),
                    90,
                )
            })
        })
        .collect();
    let mut winners: Vec<_> = handles
        .into_iter()
        .filter_map(|h| h.join().unwrap().ok())
        .collect();
    assert_eq!(winners.len(), 1);
    let b = winners.pop().unwrap();
    assert!(b.credential(wire::Target::OpenRouter).unwrap().is_sensitive());
    assert!(b.credential(wire::Target::Sarvam).is_err());
    assert_eq!(
        store::settings(&v, store::Request::View)
            .unwrap()
            .held_micro,
        60
    );
    b.settle(27).unwrap();
    assert!(b.settle(0).is_err());
    let hold = store::reserve(&v, &saved, "pending", "a", &payload(), Some(10), 20).unwrap();
    assert!(store::reserve(&v, &saved, "pending", "b", &payload(), Some(1), 20).is_err());
    let revoked = store::settings(
        &v,
        store::Request::Revoke {
            provider: Provider::Openrouter,
        },
    )
    .unwrap();
    assert_eq!((revoked.held_micro, revoked.spent_micro), (10, 27));
    assert!(!revoked.configured && !revoked.authorized && !hold.current());
    assert!(hold.credential(wire::Target::OpenRouter).is_err());
    assert!(store::reserve(&v, &saved, "other", "a", &payload(), Some(1), 20).is_err());
}

#[test]
fn manual_unpriced_byok_is_bounded_separate_and_requires_unknown_charge_ack() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let configure_manual =
        |expected_revision: u64, authorized: bool, acknowledge_uncertain: bool| {
            store::settings(
                &v,
                store::Request::ManualUnpriced {
                    expected_revision,
                    provider: Provider::Openrouter,
                    model: "fixture-cloud".into(),
                    authorized,
                    input_bytes_limit: 8192,
                    input_token_limit: 2048,
                    output_token_limit: 512,
                    request_limit: 3,
                    acknowledge_uncertain,
                },
            )
        };
    let initial = store::settings(
        &v,
        store::Request::Configure {
            permission: store::Permission::AskFirst,
            mode: Mode::Cloud,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            authorized: false,
            limit_micro: 0,
            assist_workflows: false,
            assist_extended: false,
            additional: vec![],
        },
    )
    .unwrap();
    let mut key = vec![b'K'; 32];
    let connected = store::provision(
        &v,
        &initial,
        Provider::Openrouter,
        "fixture-cloud",
        &mut key,
        || Ok(()),
    )
    .unwrap();
    let configured = store::settings(
        &v,
        store::Request::Configure {
            permission: store::Permission::AskFirst,
            mode: Mode::Cloud,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            authorized: false,
            limit_micro: 0,
            assist_workflows: false,
            assist_extended: false,
            additional: vec![],
        },
    )
    .unwrap();
    let enabled = configure_manual(configured.revision, true, false).unwrap();
    assert!(enabled.manual_unpriced_authorized);
    assert!(!enabled.dispatch_enabled);
    assert!(enabled.configured && connected.configured);
    assert!(!store::manual_cloud_candidate(&configured, "Hello"));
    assert!(store::manual_cloud_candidate(&enabled, "Hello"));
    assert!(!store::manual_cloud_candidate(&enabled, &"Ã©".repeat(4097)));
    let decision = |eligible| {
        route::choose(
            route::Work::Standard,
            route::Facts::default(),
            enabled.mode,
            enabled.permission,
            route::Grant {
                eligible,
                ..Default::default()
            },
        )
        .route
    };
    assert_eq!(decision(false), route::Route::Blocked);
    assert_eq!(decision(true), route::Route::AskFirst);
    assert_eq!(
        store::settings(&v, store::Request::View)
            .unwrap()
            .manual_requests_used,
        0
    );

    let p = wire::Prepared::new(
        wire::Target::OpenRouter,
        "fixture-cloud",
        "one exact prompt",
        64,
    )
    .unwrap();
    let scope = store::BillingScope {
        task: "manual-task",
        sibling: None,
    };
    store::can_reserve_manual(
        &v,
        &enabled,
        store::BillingScope {
            task: "manual-task",
            sibling: None,
        },
        "attempt-1",
        &p,
    )
    .unwrap();
    let binding = store::reserve_manual_linked(&v, &enabled, scope, "attempt-1", &p).unwrap();
    assert!(binding.is_manual_unpriced());
    assert!(binding.matches(&p) && binding.current());
    assert!(binding
        .credential(wire::Target::OpenRouter)
        .unwrap()
        .is_sensitive());
    assert_eq!(
        store::settings(&v, store::Request::View)
            .unwrap()
            .manual_requests_used,
        1
    );
    binding.record_manual_usage(Some(10), Some(4)).unwrap();
    assert!(!binding.current());
    let accounted = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((accounted.held_micro, accounted.spent_micro), (0, 0));
    assert_eq!(
        (
            accounted.manual_input_tokens_used,
            accounted.manual_output_tokens_used
        ),
        (10, 4)
    );
    assert_eq!(accounted.manual_usage_unknown_requests, 0);

    let mut guard = v.lock().unwrap();
    guard.as_mut().unwrap().lock().unwrap();
    drop(guard);
    let mut reopened = Vault::open(&d.path().join("test-vault")).unwrap();
    reopened.unlock(b"synthetic-test-only-vault").unwrap();
    *v.lock().unwrap() = Some(reopened);
    let reopened_view = store::settings(&v, store::Request::View).unwrap();
    assert_eq!(reopened_view.manual_requests_used, 1);

    let enabled = configure_manual(reopened_view.revision, true, false).unwrap();
    let p2 = wire::Prepared::new(
        wire::Target::OpenRouter,
        "fixture-cloud",
        "second exact prompt",
        64,
    )
    .unwrap();
    let binding = store::reserve_manual_linked(
        &v,
        &enabled,
        store::BillingScope {
            task: "manual-task-2",
            sibling: None,
        },
        "attempt-2",
        &p2,
    )
    .unwrap();
    binding.record_manual_usage(None, Some(2)).unwrap();
    let unknown = store::settings(&v, store::Request::View).unwrap();
    assert!(
        unknown.manual_unpriced_authorized,
        "missing telemetry does not revoke a completed BYOK turn"
    );
    assert_eq!(unknown.manual_uncertain_unacknowledged, 0);
    assert_eq!(
        (
            unknown.manual_input_tokens_used,
            unknown.manual_output_tokens_used
        ),
        (0, 2)
    );
    assert_eq!(unknown.manual_usage_unknown_requests, 1);
    let p3 = wire::Prepared::new(
        wire::Target::OpenRouter,
        "fixture-cloud",
        "third exact prompt",
        64,
    )
    .unwrap();
    assert!(store::can_reserve_manual(
        &v,
        &unknown,
        store::BillingScope {
            task: "manual-task-3",
            sibling: None
        },
        "attempt-3",
        &p3
    )
    .is_ok());
}

#[test]
fn manual_usage_must_fit_the_exact_reviewed_output_ceiling() {
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    let initial = store::settings(
        &v,
        store::Request::Configure {
            permission: store::Permission::AskFirst,
            mode: Mode::Cloud,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            authorized: false,
            limit_micro: 0,
            assist_workflows: false,
            assist_extended: false,
            additional: vec![],
        },
    )
    .unwrap();
    let mut key = vec![b'Q'; 32];
    store::provision(
        &v,
        &initial,
        Provider::Openrouter,
        "fixture-cloud",
        &mut key,
        || Ok(()),
    )
    .unwrap();
    let configured = store::settings(
        &v,
        store::Request::Configure {
            permission: store::Permission::AskFirst,
            mode: Mode::Cloud,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            authorized: false,
            limit_micro: 0,
            assist_workflows: false,
            assist_extended: false,
            additional: vec![],
        },
    )
    .unwrap();
    let enabled = store::settings(
        &v,
        store::Request::ManualUnpriced {
            expected_revision: configured.revision,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            authorized: true,
            input_bytes_limit: 8192,
            input_token_limit: 2048,
            output_token_limit: 1024,
            request_limit: 2,
            acknowledge_uncertain: false,
        },
    )
    .unwrap();
    let request = wire::Prepared::new(
        wire::Target::OpenRouter,
        "fixture-cloud",
        "reviewed request",
        512,
    )
    .unwrap();
    let binding = store::reserve_manual_linked(
        &v,
        &enabled,
        store::BillingScope {
            task: "reviewed-task",
            sibling: None,
        },
        "reviewed-attempt",
        &request,
    )
    .unwrap();

    assert!(binding.record_manual_usage(Some(900), Some(700)).is_err());
    let result = store::settings(&v, store::Request::View).unwrap();
    assert!(
        !result.manual_unpriced_authorized,
        "over-limit usage suspends the manual lane"
    );
    assert_eq!(
        result.manual_output_tokens_used, 700,
        "actual provider usage remains recorded"
    );
    assert_eq!(result.manual_uncertain_unacknowledged, 0);
    assert_eq!(
        result.manual_usage_unknown_requests, 0,
        "usage is known even though it exceeded the reviewed ceiling"
    );
}

struct Fixture(Arc<AtomicUsize>);
impl Exchange for Fixture {
    fn invoke(
        &self,
        p: wire::Prepared,
        c: wire::Consent,
        b: Option<&store::Binding>,
        _: &CancellationToken,
    ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
        let b = b.unwrap();
        assert!(b.matches(&p));
        assert!(b.credential(p.target())?.is_sensitive());
        assert_eq!(p.payload(), payload().payload());
        assert_eq!(c.authorized_body, p.payload());
        self.0.fetch_add(1, Ordering::SeqCst);
        let response = json!({"model":"fixture-cloud","choices":[{"index":0,"message":{"role":"assistant","content":"Solar outlook"},"finish_reason":"stop"}],"usage":{"prompt_tokens":9,"completion_tokens":2}});
        let reply = wire::decode(p.target(), response.to_string().as_bytes())?;
        let tariff = Tariff::current(Provider::Openrouter, p.model()).expect("priced fixture");
        let usage = reply.input_tokens.zip(reply.output_tokens);
        assert_eq!(usage, Some((9, 2)));
        let cost = usage.and_then(|(i, o)| tariff.charge(i, o));
        assert_eq!(cost, Some(1)); // ceil((9 + 2) nano-USD / 1000)
        Ok((reply, cost))
    }
}
fn fixture_server() -> (u16, std::sync::mpsc::Receiver<String>) {
    local_tool_fixture(4)
}
fn local_tool_fixture(turns: usize) -> (u16, std::sync::mpsc::Receiver<String>) {
    tool_fixture(turns, "ordinary")
}
fn tool_fixture(turns: usize, case: &'static str) -> (u16, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for i in 0..turns {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut r = BufReader::new(&s);
            let mut n = 0;
            loop {
                let mut h = String::new();
                assert!(r.read_line(&mut h).unwrap() > 0);
                if h == "\r\n" {
                    break;
                }
                if let Some((key, size)) = h.split_once(':') {
                    if key.eq_ignore_ascii_case("Content-Length") {
                        n = size.trim().parse().unwrap();
                    }
                }
            }
            assert!(n < 1_000_000);
            let mut data = vec![0; n];
            r.read_exact(&mut data).unwrap();
            tx.send(String::from_utf8(data).unwrap()).unwrap();
            let call = i == 0 || i == 3 || (case == "budget-write" && i == 1);
            let msg = if case == "batch" && i == 0 {
                json!({"role":"assistant","content":"","tool_calls":[
                    {"id":"read1","type":"function","function":{"name":"fs.read","arguments":r#"{"path":"input.txt"}"#}},
                    {"id":"write1","type":"function","function":{"name":"fs.write","arguments":r#"{"path":"work.txt","content":"unexpected"}"#}}]})
            } else if !matches!(case, "ordinary" | "early-write") && i == 0 {
                json!({"role":"assistant","content":"","tool_calls":[{"id":"read1","type":"function","function":{"name":"fs.read","arguments":r#"{"path":"input.txt"}"#}}]})
            } else if call {
                json!({"role":"assistant","content":"","tool_calls":[{"id":format!("call{i}"),"type":"function","function":{"name":"fs.write","arguments":"{\"path\":\"work.txt\",\"content\":\"solar\"}"}}]})
            } else {
                json!({"role":"assistant","content":if i==1{"Saved first step"}else{"Local resume"}})
            };
            let body=json!({"choices":[{"message":msg,"finish_reason":if call{"tool_calls"}else{"stop"}}],"usage":{"prompt_tokens":30,"completion_tokens":8}}).to_string();
            write!(s,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        }
    });
    (port, rx)
}
#[test]
fn one_session_real_receipt_and_memory_across_three_fixture_turns() {
    store::tariff::TEST_ROWS.with(|r| r.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    assert_eq!(
        store::settings(&v, store::Request::View).unwrap().mode,
        Mode::Local
    );
    let goal = "draft a 300 word report on solar energy";
    crate::active_task::capture(&v, goal, "conv-1");
    let task = crate::active_task::bridge_identity(&v, "conv-1")
        .unwrap()
        .unwrap();
    assert!(crate::active_task::bridge_identity(&v, "conv-2")
        .unwrap()
        .is_none());
    let mem = Arc::new(
        PaiVaultMemoryProvider::new(v.clone(), PaiVaultMemoryProviderConfig::default()).unwrap(),
    );
    mem.store(MemoryRecord {
        id: "project-a".into(),
        scope: MemoryScope::Project,
        namespace: "conv-1".into(),
        content: "solar private-marker".into(),
        attributes: BTreeMap::new(),
    })
    .unwrap();
    let (port, rx) = fixture_server();
    let mut gw = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("test-model", port).unwrap()),
        v.clone(),
        task.clone(),
    )
    .unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    gw.observations = Box::new(|r| route::Facts {
        granted: Some(4096),
        prompt_tokens: Some(if r.request_id == "r-2-1-1" { 4000 } else { 500 }),
        ..Default::default()
    });
    gw.exchange = Box::new(Fixture(count.clone()));
    let gw = Arc::new(gw);
    let work = d.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let caps = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::Workspace,
        Capability::FileRead,
        Capability::FileWrite,
    ]);
    let h = HarnessBuilder::new(Arc::new(LocalExecutionBroker::new(
        RootedFs::new(&work).unwrap(),
        Vec::<String>::new(),
    )))
    .unwrap()
    .register_model(gw.clone())
    .unwrap()
    .memory_provider(mem.clone())
    .permission_provider(Arc::new(Allowed))
    .confirmation_provider(Arc::new(Allowed))
    .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
        granted: caps.clone(),
    }))
    .build();
    let mut opts = RunOptions {
        provider: gw.id().into(),
        model: "test-model".into(),
        explicit_level: Some(ExecutionLevel::L2),
        capabilities: caps,
        memory: MemoryOptions {
            scopes: vec![MemoryScope::Project],
            namespace: "conv-1".into(),
            write_conversation: false,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut s = Session::in_memory().unwrap();
    let id = s.id().as_str().to_string();
    let c = CancellationToken::new();
    gw.checkpoint(&s).unwrap();
    let a = h
        .run_in_session(&mut s, "Write solar to work.txt", &opts, &c)
        .unwrap();
    assert_eq!(a.tool_calls, 1);
    assert_eq!(std::fs::read(work.join("work.txt")).unwrap(), b"solar");
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let _ = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let _ = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let snapshot = setup(&v);
    let b = Boundary::read(&s).unwrap();
    assert!(!b.uncertain);
    assert_eq!(b.completed.len(), 1);
    opts.tools_veto = true;
    // Measured-input fixture: the old boolean local_inadequate is gone. A
    // shortfall, not the offer itself, must select the remote route.
    gw.begin(
        &s,
        Some(Offer {
            session: id.clone(),
            request: "r-2-1-1".into(),
            body: store::digest(payload().payload()),
            revision: snapshot.revision,
            ceiling: Some(20),
            task_limit: Some(40),
            manual_caps: None,
            output: 32,
            auto_scope: true,
            exact_approval: false,
            deadline: tokio::time::Instant::now() + Duration::from_secs(15),
        }),
    )
    .unwrap();
    let remote = h
        .run_in_session(&mut s, "Suggest a heading", &opts, &c)
        .unwrap();
    assert_eq!(remote.output, "Solar outlook");
    assert_eq!(remote.session_id, id);
    assert_eq!(
        gw.delivery_receipt(),
        Some(("openrouter:fixture-cloud".into(), [Some(9), Some(2)]))
    );
    let settled = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((settled.spent_micro, settled.held_micro), (1, 0));
    // Tighten policy mid-task without losing the session or replay guard.
    let local = configure(&v, Mode::Local);
    assert!(!local.authorized);
    opts.tools_veto = false;
    gw.checkpoint(&s).unwrap();
    let last = h
        .run_in_session(&mut s, "Resume the solar report", &opts, &c)
        .unwrap();
    assert_eq!(last.output, "Local resume");
    assert!(
        gw.delivery_receipt().is_none(),
        "do not reuse the cloud receipt after switching"
    );
    assert_eq!(last.session_id, id);
    let body = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    for text in [
        "Solar outlook",
        "work.txt",
        "private-marker",
        "Saved first step",
    ] {
        assert!(body.contains(text), "missing {text}")
    }
    assert_eq!(
        crate::active_task::bridge_identity(&v, "conv-1").unwrap(),
        Some(task)
    );
    assert_eq!(
        mem.retrieve(MemoryScope::Project, "conv-1", "project-a")
            .unwrap()
            .unwrap()
            .content,
        "solar private-marker"
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // Change bytes outside the run: replay would overwrite the independent sentinel.
    std::fs::write(work.join("work.txt"), b"sentinel").unwrap();
    gw.checkpoint(&s).unwrap();
    assert!(h
        .run_in_session(&mut s, "Continue the solar task", &opts, &c)
        .is_err());
    assert_eq!(std::fs::read(work.join("work.txt")).unwrap(), b"sentinel");
    assert_eq!(
        s.events()
            .iter()
            .filter(|e| matches!(e.data, EventData::ToolCall { .. }))
            .count(),
        1
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
    println!("same session; actual file write=1; remote fixture=1; retained task, verification, memory, context; duplicate with new ID blocked");
}

#[test]
fn replace_local_identity_across_vault_restart() {
    use crate::{learning_preferences as pref, learning_skills as skills};
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("test-vault");
    let v = vault(d.path());
    let vault_id = v
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .vault_id()
        .unwrap()
        .to_owned();
    let preference = "Use short paragraphs for solar reports";
    let task = "Draft a 300 word report on solar energy";
    let mut prior = String::new();
    let mut original = None;
    for (index, model) in ["local-fixture-a", "local-fixture-b"]
        .into_iter()
        .enumerate()
    {
        let start = std::time::Instant::now();
        if index == 1 {
            let mut g = v.lock().unwrap();
            let mut previous = g.take().unwrap();
            previous.lock().unwrap();
            drop(previous);
            let mut next = Vault::open(&root).unwrap();
            next.unlock(b"synthetic-test-only-vault").unwrap();
            *g = Some(next);
        }
        let (port, rx) = fixture_server_for_identity(index);
        let provider = Arc::new(
            Gateway::new(
                LocalGateway(PaiLlamaLocalProvider::new(model, port).unwrap()),
                v.clone(),
                "continuity".into(),
            )
            .unwrap(),
        );
        let memory = Arc::new(
            PaiVaultMemoryProvider::new(v.clone(), PaiVaultMemoryProviderConfig::default())
                .unwrap(),
        );
        let h = HarnessBuilder::local_embedded(d.path())
            .unwrap()
            .register_model(provider.clone())
            .unwrap()
            .register_tool(Arc::new(inbharat_harness_core::BoundedEvalTool::default()))
            .unwrap()
            .memory_provider(memory)
            .route_policy(inbharat_harness_core::RoutePolicy {
                deterministic_consult: true,
                ..Default::default()
            })
            .confirmation_provider(Arc::new(Allowed))
            .build();
        if index == 0 {
            pref::save_preference(
                v.clone(),
                &vault_id,
                preference,
                pref::PREFERENCE_SOURCE_USER,
                None,
            )
            .unwrap();
            crate::active_task::capture(&v, task, "continuity");
            original = crate::active_task::bridge_identity(&v, "continuity").unwrap();
            assert!(original.is_some());
            let mut lock = v.lock().unwrap();
            assert_eq!(
                skills::install_builtin_skills_into_vault(lock.as_mut().unwrap(), &root)
                    .unwrap()
                    .0,
                24
            );
        }
        assert_eq!(
            crate::active_task::bridge_identity(&v, "continuity").unwrap(),
            original
        );
        // Registry exercise only, not a trained or loaded adapter. A model-specific
        // binding must not alter universal preference or skill records.
        if index == 1 {
            use crate::model_compat as registry;
            let mut g = v.lock().unwrap();
            let live = g.as_mut().unwrap();
            let a = store::digest(b"synthetic-base-A");
            let b = store::digest(b"synthetic-base-B");
            let entry = registry::adapter_entry_new(
                &store::digest(b"synthetic-adapter"),
                &a,
                None,
                crate::learning_corrections::WORKSPACE_PERSONAL,
            )
            .unwrap();
            registry::save_adapter_entry_to_vault(live, &root, &entry).unwrap();
            let list = registry::load_adapter_entries_from_vault(&root, live);
            assert_eq!(list.len(), 1);
            assert!(registry::compat_check(&a, &list[0]).is_ok());
            assert!(registry::compat_check(&b, &list[0]).is_err());
            assert_eq!(
                registry::remove_adapter_entry_from_vault(live, &root, &entry.adapter_id).unwrap(),
                1
            );
            assert!(registry::load_adapter_entries_from_vault(&root, live).is_empty());
        }
        let saved = pref::list_preferences(v.clone(), &vault_id).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].content, preference);
        assert_eq!(saved[0].source, "user");
        {
            let g = v.lock().unwrap();
            let unlocked = g.as_ref().unwrap();
            let installed = skills::load_imported_skills_from_vault(&root, unlocked);
            assert_eq!(installed.len(), 24);
            let hashes: Vec<_> = installed
                .iter()
                .map(|x| (&x.skill_key, &x.content_sha256, &x.approval_sha256))
                .collect();
            let hash = store::digest(&serde_json::to_vec(&hashes).unwrap());
            if index == 0 {
                prior = hash
            } else {
                assert_eq!(prior, hash)
            }
            let rider = |ids: &[String]| {
                skills::skill_prompt_rider_from_vault(
                    &root,
                    unlocked,
                    "organize files",
                    "personal",
                    ids,
                )
            };
            assert!(rider(&[]).is_none());
            assert!(rider(&["fs.read".into(), "fs.list".into(), "fs.write".into()]).is_some());
        }
        let mut opts = RunOptions {
            provider: provider.id().into(),
            model: model.into(),
            explicit_level: Some(ExecutionLevel::L0),
            tools_veto: true,
            capabilities: CapabilitySet::from_slice(&[
                Capability::Model,
                Capability::Workspace,
                Capability::FileRead,
            ]),
            memory: MemoryOptions {
                scopes: vec![MemoryScope::Preferences, MemoryScope::Conversation],
                namespace: vault_id.clone(),
                conversation_namespace: Some("continuity".into()),
                write_conversation: true,
                max_context_bytes: 4096,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut s = Session::in_memory().unwrap();
        let token = CancellationToken::new();
        provider.checkpoint(&s).unwrap();
        let prompt = if index == 0 {
            "Solar reports: keep project marker ORCHID in this conversation"
        } else {
            "Continue the solar report"
        };
        let now = std::time::Instant::now();
        let r = h.run_in_session(&mut s, prompt, &opts, &token).unwrap();
        let delay = now.elapsed();
        let posted = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(posted.contains(preference));
        if index == 1 {
            assert!(posted.contains("ORCHID") && posted.contains("First outline"));
            assert_eq!(r.output, "Fixture saw the saved context");
        }
        opts.tools_veto = false;
        opts.explicit_level = Some(ExecutionLevel::L3);
        opts.deterministic_consult = true;
        opts.memory.write_conversation = false;
        provider.checkpoint(&s).unwrap();
        let math = h
            .run_in_session(&mut s, "Calculate 19*37", &opts, &token)
            .unwrap();
        assert!(math.output.contains("703"));
        assert_eq!(math.tool_calls, 1);
        println!("{model}: preference delivered, 24 skills and task identity, permission filtering, model-free arithmetic; HTTP fixture turn_us={} setup_plus_test_ms={}",delay.as_micros(),start.elapsed().as_millis());
    }
}
fn fixture_server_for_identity(index: usize) -> (u16, std::sync::mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut r = BufReader::new(&s);
        let mut n = 0;
        loop {
            let mut h = String::new();
            assert!(r.read_line(&mut h).unwrap() > 0);
            if h == "\r\n" {
                break;
            }
            if let Some((key, size)) = h.split_once(':') {
                if key.eq_ignore_ascii_case("Content-Length") {
                    n = size.trim().parse().unwrap();
                }
            }
        }
        assert!(n < 100_000);
        let mut data = vec![0; n];
        r.read_exact(&mut data).unwrap();
        let posted = String::from_utf8(data).unwrap();
        let answer = if index == 0 {
            "First outline"
        } else if posted.contains("ORCHID")
            && posted.contains("Use short paragraphs")
            && posted.contains("First outline")
        {
            "Fixture saw the saved context"
        } else {
            "missing"
        };
        tx.send(posted).unwrap();
        let body=json!({"choices":[{"message":{"role":"assistant","content":answer},"finish_reason":"stop"}]}).to_string();
        write!(s,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
    });
    (port, rx)
}
#[test]
fn authorized_policy_is_not_a_dispatch_grant_and_failure_is_not_retried() {
    store::tariff::TEST_ROWS.with(|r| r.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    use inbharat_harness_core::providers::ModelMessage;
    struct Broken(Arc<AtomicUsize>);
    impl Exchange for Broken {
        fn invoke(
            &self,
            _: wire::Prepared,
            _: wire::Consent,
            _: Option<&store::Binding>,
            _: &CancellationToken,
        ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(wire::Error::Timeout)
        }
    }
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    let policy = configure(&v, Mode::Cloud);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let model =
        PaiLlamaLocalProvider::new("test-model", server.local_addr().unwrap().port()).unwrap();
    let mut gw = Gateway::new(LocalGateway(model), v.clone(), "case".into()).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    gw.exchange = Box::new(Broken(calls.clone()));
    let s = Session::in_memory().unwrap();
    let c = CancellationToken::new();
    let mut r = ModelRequest {
        request_id: "r-1-1-1".into(),
        model: "test-model".into(),
        provider: gw.id().into(),
        system: "local only".into(),
        messages: vec![ModelMessage {
            role: ModelRole::User,
            content: "Suggest a heading".into(),
        }],
        tools: vec![],
        attachments: vec![],
        max_output_bytes: 128,
    };
    let issue = || Offer {
        session: s.id().as_str().into(),
        request: "r-1-1-1".into(),
        body: store::digest(payload().payload()),
        revision: policy.revision,
        ceiling: Some(10),
        task_limit: Some(10),
        manual_caps: None,
        output: 32,
        auto_scope: true,
        exact_approval: false,
        deadline: tokio::time::Instant::now() + Duration::from_secs(10),
    };
    gw.checkpoint(&s).unwrap();
    assert!(gw
        .stream(&r, &c, &mut |_| panic!("unexpected output"))
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // An aborted attempt cannot leave an offer for a fresh cancellation token.
    gw.begin(&s, Some(issue())).unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel(inbharat_harness_core::CancelCause::User);
    assert!(gw.stream(&r, &cancelled, &mut |_| panic!()).is_err());
    assert!(gw.delivery_receipt().is_none());
    assert!(gw.stream(&r, &c, &mut |_| panic!()).is_err());
    gw.begin(&s, Some(issue())).unwrap();
    r.model.push('!');
    assert!(gw.stream(&r, &c, &mut |_| panic!()).is_err());
    r.model.pop();
    assert!(gw.stream(&r, &c, &mut |_| panic!()).is_err());
    gw.begin(&s, Some(issue())).unwrap();
    r.messages[0].content.push('!');
    assert!(gw.stream(&r, &c, &mut |_| panic!()).is_err());
    r.messages[0].content.pop();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    gw.begin(&s, Some(issue())).unwrap();
    assert!(gw.stream(&r, &c, &mut |_| panic!()).is_err());
    assert!(gw.stream(&r, &c, &mut |_| panic!()).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        store::settings(&v, store::Request::View)
            .unwrap()
            .held_micro,
        10
    );
    assert!(gw.checkpoint(&s).is_err());
    // Rebuilding the gateway loses its in-memory blocked flag. The vault must
    // still reject both the original attempt and a renumbered retry.
    let mut next = Gateway::new(
        LocalGateway(
            PaiLlamaLocalProvider::new("test-model", server.local_addr().unwrap().port()).unwrap(),
        ),
        v.clone(),
        "case".into(),
    )
    .unwrap();
    next.exchange = Box::new(Broken(calls.clone()));
    for id in ["r-1-1-1", "r-1-1-2"] {
        r.request_id = id.into();
        let mut retry = issue();
        retry.request = id.into();
        retry.task_limit = Some(50); // room for another charge; not a budget denial
        next.begin(&s, Some(retry)).unwrap();
        assert!(next.stream(&r, &c, &mut |_| panic!()).is_err());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let view = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((view.held_micro, view.spent_micro), (10, 0));
    assert_eq!(
        server.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
#[test]
fn ask_first_is_exact_one_time_and_denial_is_free() {
    store::tariff::TEST_ROWS.with(|r| r.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    use inbharat_harness_core::providers::ModelMessage;
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    setup(&v);
    let config:store::Request=serde_json::from_value(json!({"action":"configure","mode":"cloud","model":"fixture-cloud","provider":"openrouter","authorized":true,"limit_micro":100})).unwrap();
    let policy = store::settings(&v, config).unwrap();
    assert_eq!(policy.permission, store::Permission::AskFirst);
    let asks = Arc::new(AtomicUsize::new(0));
    let review = asks.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let mut gw = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("test-model", 12345).unwrap()),
        v.clone(),
        "review".into(),
    )
    .unwrap()
    .with_review(move |preview, _| {
        assert_eq!(preview.maximum, Some(10));
        assert_eq!(preview.payload.as_bytes(), payload().payload());
        assert_eq!(preview.provider, "openrouter");
        assert_eq!(preview.model, "fixture-cloud");
        review.fetch_add(1, Ordering::SeqCst) == 1
    });
    gw.exchange = Box::new(Fixture(calls.clone()));
    let s = Session::in_memory().unwrap();
    let c = CancellationToken::new();
    for n in 1..=2 {
        let id = format!("r-{n}-1-1");
        let r = ModelRequest {
            request_id: id.clone(),
            model: "test-model".into(),
            provider: gw.id().into(),
            system: "private".into(),
            messages: vec![ModelMessage {
                role: ModelRole::User,
                content: "Suggest a heading".into(),
            }],
            tools: vec![],
            attachments: vec![],
            max_output_bytes: 512,
        };
        gw.begin(
            &s,
            Some(Offer {
                session: s.id().as_str().into(),
                request: id,
                body: store::digest(payload().payload()),
                revision: policy.revision,
                ceiling: Some(10),
                task_limit: Some(50),
                manual_caps: None,
                output: 32,
                auto_scope: true,
                exact_approval: false,
                deadline: tokio::time::Instant::now() + Duration::from_secs(20),
            }),
        )
        .unwrap();
        assert_eq!(gw.stream(&r, &c, &mut |_| Ok(())).is_ok(), n == 2);
        assert!(gw.stream(&r, &c, &mut |_| panic!()).is_err());
        let ledger = store::settings(&v, store::Request::View).unwrap();
        // Denial is free; the approved turn settles once, even after a replay attempt.
        assert_eq!(
            (ledger.spent_micro, ledger.held_micro),
            (u64::from(n == 2), 0)
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(asks.load(Ordering::SeqCst), 2);
}

#[test]
fn interrupted_tool_invalidates_unconsumed_offer_even_after_recovery() {
    use inbharat_harness_core::providers::ModelMessage;
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    let policy = configure(&v, Mode::Cloud);
    let calls = Arc::new(AtomicUsize::new(0));
    for recovered in [false, true] {
        let mut gw = Gateway::new(
            LocalGateway(PaiLlamaLocalProvider::new("test-model", 12345).unwrap()),
            v.clone(),
            "interrupted".into(),
        )
        .unwrap();
        gw.exchange = Box::new(Fixture(calls.clone()));
        let mut s = Session::in_memory().unwrap();
        let r = ModelRequest {
            request_id: "r-2-1-1".into(),
            model: "test-model".into(),
            provider: gw.id().into(),
            system: "private".into(),
            messages: vec![ModelMessage {
                role: ModelRole::User,
                content: "Suggest a heading".into(),
            }],
            tools: vec![],
            attachments: vec![],
            max_output_bytes: 512,
        };
        let id = s.id().as_str().to_owned();
        let issue = || Offer {
            session: id.clone(),
            request: r.request_id.clone(),
            body: store::digest(payload().payload()),
            revision: policy.revision,
            ceiling: Some(10),
            task_limit: Some(50),
            manual_caps: None,
            output: 32,
            auto_scope: true,
            exact_approval: false,
            deadline: tokio::time::Instant::now() + Duration::from_secs(20),
        };
        gw.begin(&s, Some(issue())).unwrap();
        s.append(EventData::TurnStart { turn: 1 }).unwrap();
        s.append(EventData::StepStart {
            turn: 1,
            step: 1,
            attempt: 1,
        })
        .unwrap();
        s.append(EventData::ToolCall {
            call_id: "unconfirmed".into(),
            tool_id: "fs.write".into(),
            arguments: Value::Null,
        })
        .unwrap();
        if recovered {
            s.recover(8).unwrap();
            assert!(s.replay().unwrap().balanced);
            assert!(Boundary::read(&s).unwrap().uncertain);
            assert!(gw.begin(&s, Some(issue())).is_err());
        } else {
            assert!(gw.checkpoint(&s).is_err());
        }
        // A caller retaining the original request must not spend the old grant.
        let result = gw.stream(&r, &CancellationToken::new(), &mut |_| Ok(()));
        assert_eq!(calls.load(Ordering::SeqCst), 0, "recovered={recovered}");
        assert!(result.is_err());
        let view = store::settings(&v, store::Request::View).unwrap();
        assert_eq!((view.held_micro, view.spent_micro), (0, 0));
    }
}

#[test]
fn host_direct_l0_consumes_one_review_and_exports_only_current_text() {
    struct PriceFixture;
    impl Exchange for PriceFixture {
        fn invoke(
            &self,
            p: wire::Prepared,
            c: wire::Consent,
            b: Option<&store::Binding>,
            _: &CancellationToken,
        ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
            let left = c
                .deadline
                .saturating_duration_since(tokio::time::Instant::now());
            assert!(!left.is_zero() && left <= Duration::from_secs(90));
            assert!(b.unwrap().matches(&p));
            assert_eq!(p.payload(), c.authorized_body);
            assert_eq!(
                p.payload(),
                wire::Prepared::new(
                    wire::Target::OpenRouter,
                    "fixture-cloud",
                    "Suggest a heading",
                    32
                )
                .unwrap()
                .payload()
            );
            Ok((wire::decode(p.target(),br#"{"model":"fixture-cloud","choices":[{"index":0,"message":{"role":"assistant","content":"Solar outlook"},"finish_reason":"stop"}],"usage":{"prompt_tokens":9,"completion_tokens":2}}"#)?,Some(1)))
        }
    }
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    let snapshot = configure(&v, Mode::Cloud);
    let tariff = Tariff::parse(
        "openrouter|fixture-cloud|1|1|8192|100|999",
        Provider::Openrouter,
        "fixture-cloud",
        1,
    )
    .unwrap();
    let asks = Arc::new(AtomicUsize::new(0));
    let counter = asks.clone();
    // Explicit Cloud fixture: no localhost endpoint, manager or desktop capabilities.
    let mut gw = Gateway::cloud_only(
        v.clone(),
        "direct".into(),
        &snapshot.vault_id,
        snapshot.revision,
    )
    .unwrap()
    .with_review(move |preview, _| {
        assert!(!preview.payload.contains("private"));
        assert!(!preview.payload.contains("SENTINEL"));
        assert!(!preview.payload.contains(&"X".repeat(32)));
        assert_eq!(preview.maximum, Some(9));
        assert!(preview.deadline <= tokio::time::Instant::now() + Duration::from_secs(90));
        counter.fetch_add(1, Ordering::SeqCst);
        true
    });
    gw.exchange = Box::new(PriceFixture);
    let gw = Arc::new(gw);
    let caps = CapabilitySet::from_slice(&[Capability::Model]);
    let h = HarnessBuilder::new(Arc::new(LocalExecutionBroker::new(
        RootedFs::new(d.path()).unwrap(),
        Vec::<String>::new(),
    )))
    .unwrap()
    .register_model(gw.clone())
    .unwrap()
    .permission_provider(Arc::new(Allowed))
    .confirmation_provider(Arc::new(Allowed))
    .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
        granted: caps.clone(),
    }))
    .build();
    let opts = RunOptions {
        provider: gw.id().into(),
        model: snapshot.model.clone(),
        explicit_level: Some(ExecutionLevel::L0),
        tools_veto: true,
        capabilities: caps,
        ..Default::default()
    };
    // Synthetic markers only. The exchange above asserts byte equality to the single raw request.
    let prompt = "private history VAULT_SENTINEL KNOWLEDGE_SENTINEL FILE_SENTINEL\nSuggest a heading\nprivate clock";
    let mut s = Session::in_memory().unwrap();
    gw.issue(&s, prompt, "Suggest a heading", &snapshot, Some(tariff), 32)
        .unwrap();
    let result = h
        .run_in_session(&mut s, prompt, &opts, &CancellationToken::new())
        .unwrap();
    assert_eq!(result.output, "Solar outlook");
    assert_eq!(
        gw.delivery_receipt(),
        Some(("openrouter:fixture-cloud".into(), [Some(9), Some(2)]))
    );
    assert_eq!(
        gw.delivered_model().as_deref(),
        Some("openrouter:fixture-cloud")
    );
    assert_eq!(asks.load(Ordering::SeqCst), 1);
    let view = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((view.spent_micro, view.held_micro), (1, 0));
    let history: Vec<_> = s.events().iter().skip(1).map(|e| e.data.clone()).collect();
    assert_eq!(next_direct_turn(history.iter()).unwrap(), 2);
    for extra in [
        EventData::Attachment {
            id: "a".into(),
            media_type: "image/png".into(),
            bytes: 1,
            digest: "test".into(),
        },
        EventData::CredentialReference {
            provider: "local".into(),
            scope: "private".into(),
        },
        EventData::Cancellation {
            cause: "user".into(),
        },
    ] {
        let mut altered = history.clone();
        altered.insert(3, extra);
        assert!(next_direct_turn(altered.iter()).is_err());
    }
    let mut truncated = history.clone();
    for event in &mut truncated {
        if let EventData::AssistantMessage { finish, .. } = event {
            *finish = "length".into();
        }
    }
    assert!(next_direct_turn(truncated.iter()).is_err());
    let refreshed = store::settings(&v, store::Request::View).unwrap();
    gw.issue(
        &s,
        prompt,
        "Suggest a heading",
        &refreshed,
        Some(tariff),
        32,
    )
    .unwrap();
    let second = h
        .run_in_session(&mut s, prompt, &opts, &CancellationToken::new())
        .unwrap();
    assert_eq!(second.output, "Solar outlook");
    assert_eq!(asks.load(Ordering::SeqCst), 2);
    assert_eq!(
        store::settings(&v, store::Request::View)
            .unwrap()
            .spent_micro,
        2
    );
    // A new Gateway belongs to a new host session; retrying a different one is prohibited.
    let s = Session::in_memory().unwrap();
    assert!(gw
        .issue(&s, prompt, "Suggest a heading", &snapshot, Some(tariff), 32)
        .is_err());
}

#[test]
fn task_admission_precedes_review_and_rechecks_revocation() {
    use inbharat_harness_core::providers::ModelMessage;
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    let policy = configure(&v, Mode::Cloud);
    let calls = Arc::new(AtomicUsize::new(0));
    let reviews = Arc::new(AtomicUsize::new(0));
    let seen = reviews.clone();
    let shared = v.clone();
    let mut gw = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("test-model", 12345).unwrap()),
        v.clone(),
        "task".into(),
    )
    .unwrap()
    .with_host(
        "report",
        |_| route::Facts::default(),
        |d| {
            assert_eq!(d.output_ceiling, 32);
            assert!(matches!(
                d.route,
                route::Route::Blocked | route::Route::AskFirst
            ));
        },
    )
    .with_review(move |_, _| {
        seen.fetch_add(1, Ordering::SeqCst);
        store::settings(
            &shared,
            store::Request::Revoke {
                provider: Provider::Openrouter,
            },
        )
        .unwrap();
        true
    });
    gw.exchange = Box::new(Fixture(calls.clone()));
    let s = Session::in_memory().unwrap();
    let r = ModelRequest {
        request_id: "r-1-1-1".into(),
        model: "test-model".into(),
        provider: gw.id().into(),
        system: "private".into(),
        messages: vec![ModelMessage {
            role: ModelRole::User,
            content: "Suggest a heading".into(),
        }],
        tools: vec![],
        attachments: vec![],
        max_output_bytes: 512,
    };
    let attempt = |limit| {
        gw.begin(
            &s,
            Some(Offer {
                session: s.id().as_str().into(),
                request: r.request_id.clone(),
                body: store::digest(payload().payload()),
                revision: policy.revision,
                ceiling: Some(10),
                task_limit: Some(limit),
                manual_caps: None,
                output: 32,
                auto_scope: false,
                exact_approval: false,
                deadline: tokio::time::Instant::now() + Duration::from_secs(20),
            }),
        )
        .unwrap();
        assert!(gw
            .stream(&r, &CancellationToken::new(), &mut |_| panic!())
            .is_err());
    };
    let hold = store::reserve(&v, &policy, "task", "prior", &payload(), Some(30), 50).unwrap();
    attempt(50); // pending charge, even though both budgets have room
    assert_eq!(reviews.load(Ordering::SeqCst), 0);
    hold.settle(26).unwrap();
    attempt(35); // cumulative task cost 36, account still has 74
    assert_eq!(reviews.load(Ordering::SeqCst), 0);
    attempt(36); // exact fit, but revoked while reviewing
    assert_eq!(reviews.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let view = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((view.spent_micro, view.held_micro), (26, 0));
    assert!(!view.authorized);
}

#[test]
fn same_id_stale_snapshot_cannot_erase_receipt_fence() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let gw = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("test-model", 12345).unwrap()),
        v,
        "scope".into(),
    )
    .unwrap();
    let sessions = inbharat_harness_core::SessionStore::open(d.path().join("sessions")).unwrap();
    let mut s = sessions.create().unwrap();
    s.checkpoint().unwrap();
    let stale = sessions.resume(s.id()).unwrap();
    for event in [
        EventData::TurnStart { turn: 1 },
        EventData::StepStart {
            turn: 1,
            step: 1,
            attempt: 1,
        },
        EventData::ToolCall {
            call_id: "c".into(),
            tool_id: "fs.write".into(),
            arguments: Value::Null,
        },
        EventData::ToolResult {
            call_id: "c".into(),
            tool_id: "fs.write".into(),
            output: Value::Bool(true),
            synthesized: false,
        },
        EventData::Verification {
            call_id: "c".into(),
            passed: true,
            detail: "verified".into(),
        },
        EventData::StepEnd {
            reason: "complete".into(),
        },
        EventData::TurnEnd {
            reason: "complete".into(),
        },
    ] {
        s.append(event).unwrap();
    }
    gw.checkpoint(&s).unwrap();
    // Adopting history on a fresh Gateway must arm the same proposal fence
    // as a live cloud-to-local switch.
    assert!(gw.turn.lock().unwrap().switched);
    assert!(gw.checkpoint(&stale).is_err());
    assert!(!gw.turn.lock().unwrap().checkpoint_valid);
    gw.checkpoint(&s).unwrap();
    assert_eq!(gw.turn.lock().unwrap().boundary.completed.len(), 1);
}

/// Fresh Gateway + fresh Harness Session per turn, as in Desktop. No live
/// provider or secret; localhost serves only the two local model responses.
#[test]
fn desktop_auto_pool_review_and_checkpoint_return() {
    const RATES: &str =
        "openrouter|fixture-cloud|2|2|8192|100|999;sarvam|fixture-small|1|1|8192|100|999";
    assert!(Tariff::read_catalog(&format!("{RATES};{RATES}"), 1).is_empty());
    assert!(Tariff::read_catalog(RATES, 849).is_empty());
    store::tariff::TEST_ROWS.with(|c| c.set(Some(RATES)));
    struct Offline;
    impl Exchange for Offline {
        fn invoke(
            &self,
            p: wire::Prepared,
            c: wire::Consent,
            b: Option<&store::Binding>,
            _: &CancellationToken,
        ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
            let binding = b.unwrap();
            assert!(binding.matches(&p) && binding.current());
            assert!(binding.credential(wire::Target::OpenRouter).is_err());
            assert!(binding.credential(wire::Target::Sarvam).is_ok());
            assert_eq!(p.target(), wire::Target::Sarvam);
            assert_eq!(p.payload(), c.authorized_body);
            assert_eq!(
                p.payload(),
                wire::Prepared::new(
                    wire::Target::Sarvam,
                    "fixture-small",
                    "Compare solar and wind",
                    4096
                )
                .unwrap()
                .payload()
            );
            Ok((wire::decode(p.target(),br#"{"model":"fixture-small","choices":[{"index":0,"message":{"role":"assistant","content":"ORCHID"},"finish_reason":"stop"}],"usage":{"prompt_tokens":11,"completion_tokens":2}}"#)?,Some(1)))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    let first = setup(&v);
    assert!(!first.assist_extended && first.additional.is_empty());
    let after = store::provision(
        &v,
        &first,
        Provider::Sarvam,
        "fixture-small",
        &mut [b'Y'; 32],
        || Ok(()),
    )
    .unwrap();
    assert!(!after.authorized);
    let active = store::settings(
        &v,
        store::Request::Configure {
            mode: Mode::Hybrid,
            permission: store::Permission::Auto,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            limit_micro: 100,
            authorized: true,
            assist_workflows: false,
            assist_extended: true,
            additional: vec![store::Profile {
                provider: Provider::Sarvam,
                model: "fixture-small".into(),
            }],
        },
    )
    .unwrap();
    assert!(active.dispatch_enabled);
    let asks = Arc::new(AtomicUsize::new(0));
    let mut prior = None;
    for (i, (raw, prompt, expected)) in [
        (
            "Suggest a heading",
            "Use short paragraphs\nSuggest a heading",
            "First outline",
        ),
        (
            "Compare solar and wind",
            "Use short paragraphs\nFirst outline\nCompare solar and wind",
            "ORCHID",
        ),
        (
            "Compare energy costs",
            "Use short paragraphs\nFirst outline\nORCHID\nCompare energy costs",
            "Fixture saw the saved context",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (port, rx) = if i == 1 {
            (1, None)
        } else {
            let (port, rx) = fixture_server_for_identity(i);
            (port, Some(rx))
        };
        let counter = asks.clone();
        let mut gateway = Gateway::new(
            LocalGateway(PaiLlamaLocalProvider::new("test-model", port).unwrap()),
            v.clone(),
            "task-auto".into(),
        )
        .unwrap()
        .with_thread("thread-auto", 42, prior.take())
        .with_host(
            raw,
            |_| route::Facts::default(),
            move |decision| match i {
                0 => assert_eq!(decision.route, route::Route::Local),
                1 => assert!(
                    decision.route == route::Route::AskFirst
                        && decision.reason.contains("local checkpoint")
                ),
                _ => assert!(
                    decision.route == route::Route::Local
                        && decision.reason.contains("cloud reply checkpoint")
                ),
            },
        )
        .with_review(move |preview, _| {
            assert_eq!(i, 1);
            assert_eq!(preview.provider, "sarvam");
            assert_eq!(preview.maximum, Some(13));
            assert_eq!(preview.model, "fixture-small");
            assert!(
                !preview.payload.contains("First outline")
                    && !preview.payload.contains("paragraphs")
            );
            counter.fetch_add(1, Ordering::SeqCst);
            true
        });
        gateway.exchange = Box::new(Offline);
        let gw = Arc::new(gateway);
        let caps = CapabilitySet::from_slice(&[Capability::Model]);
        let h = HarnessBuilder::new(Arc::new(LocalExecutionBroker::new(
            RootedFs::new(dir.path()).unwrap(),
            Vec::<String>::new(),
        )))
        .unwrap()
        .register_model(gw.clone())
        .unwrap()
        .permission_provider(Arc::new(Allowed))
        .confirmation_provider(Arc::new(Allowed))
        .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
            granted: caps.clone(),
        }))
        .build();
        let opts = RunOptions {
            provider: gw.id().into(),
            model: "test-model".into(),
            explicit_level: Some(ExecutionLevel::L0),
            tools_veto: true,
            capabilities: caps,
            ..Default::default()
        };
        let mut s = Session::in_memory().unwrap();
        gw.direct_checkpoint(&s, prompt, raw).unwrap();
        let result = h
            .run_in_session(&mut s, prompt, &opts, &CancellationToken::new())
            .unwrap();
        assert_eq!(result.output, expected);
        if let Some(rx) = rx {
            assert!(rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .contains(raw));
        }
        gw.record_text_checkpoint(&s, &result.output);
        prior = Some(store::digest(result.output.as_bytes()));
    }
    assert_eq!(asks.load(Ordering::SeqCst), 1);
    let after = store::settings(
        &v,
        store::Request::Revoke {
            provider: Provider::Sarvam,
        },
    )
    .unwrap();
    assert!(after.additional.is_empty() && !after.connected.contains(&Provider::Sarvam));
    assert_eq!((after.spent_micro, after.held_micro), (1, 0));
    store::tariff::TEST_ROWS.with(|c| c.set(None));
}

#[test]
fn quota_free_direct_review_and_actual_usage() {
    struct Mock;
    impl Exchange for Mock {
        fn invoke(
            &self,
            p: wire::Prepared,
            c: wire::Consent,
            b: Option<&store::Binding>,
            _: &CancellationToken,
        ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
            assert_eq!(p.payload(), c.authorized_body);
            assert!(b.unwrap().matches(&p));
            let j: serde_json::Value = serde_json::from_slice(p.payload()).unwrap();
            assert_eq!(
                j["messages"],
                json!([{"role":"user","content":"current only"}])
            );
            assert!(j.get("max_completion_tokens").is_none() && j.get("max_tokens").is_none());
            Ok((wire::decode(p.target(),br#"{"model":"fixture-cloud","choices":[{"index":0,"message":{"role":"assistant","content":"answer"},"finish_reason":"stop"}],"usage":{"prompt_tokens":40001,"completion_tokens":35000}}"#)?,None))
        }
    }
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let view = || store::settings(&v, store::Request::View).unwrap();
    store::provision(
        &v,
        &view(),
        Provider::Openrouter,
        None::<&str>,
        &mut [b'X'; 32],
        || Ok(()),
    )
    .unwrap();
    let active = hybrid_choice(&v, Mode::Cloud, false).unwrap();
    let mut g = Gateway::cloud_only(v.clone(), "scope".into(), &active.vault_id, active.revision)
        .unwrap()
        .with_review(|p, _| {
            assert!(
                p.output_token_limit.is_none() && p.maximum.is_none() && p.request_limit.is_none()
            );
            !p.payload.contains("NEVER_EXPORT")
        });
    g.exchange = Box::new(Mock);
    let session = Session::in_memory().unwrap();
    let c = CancellationToken::new();
    g.direct_checkpoint(&session, "NEVER_EXPORT\ncurrent only", "current only")
        .unwrap();
    {
        let mut t = g.turn.lock().unwrap();
        let mut offer = t.offer.take().unwrap();
        let packet = wire::Prepared::direct(
            Provider::Openrouter.target(),
            &active.model,
            "current only",
            offer.output,
        )
        .unwrap();
        g.review_once(&active, &mut offer, &packet, &c).unwrap();
        let key = format!("{}:{}", offer.session, offer.request);
        let reply = g
            .exchange_checked(
                &c,
                &active,
                &offer,
                packet,
                None,
                &key,
                wire::CLOUD_RESPONSE,
                &mut t,
            )
            .unwrap();
        assert_eq!(reply.text, "answer");
    }
    let after = view();
    assert_eq!(
        (
            after.manual_input_tokens_used,
            after.manual_output_tokens_used
        ),
        (40001, 35000)
    );
    assert!(after.manual_unpriced_authorized && after.manual_uncertain_unacknowledged == 0);
    let limited = store::settings(
        &v,
        store::Request::CloudLimits {
            expected_revision: after.revision,
            limits: store::DirectLimits {
                input_bytes: 90000,
                output_tokens: 50000,
                manual_input_tokens: 0,
            },
        },
    )
    .unwrap();
    assert!(!limited.manual_unpriced_authorized);
    let owner = hybrid_choice(&v, Mode::Cloud, false).unwrap();
    assert_eq!(owner.manual_output_token_limit, 50000);
    let none = wire::Prepared::direct(Provider::Openrouter.target(), &owner.model, "ignored limit", 0)
        .unwrap();
    assert!(store::can_reserve_manual(
        &v,
        &owner,
        store::BillingScope {
            task: "scope",
            sibling: None
        },
        "bad",
        &none
    )
    .is_err());
    let reset = store::settings(
        &v,
        store::Request::ProviderDefaults {
            expected_revision: owner.revision,
        },
    )
    .unwrap();
    assert!(!reset.manual_unpriced_authorized && reset.direct_limits.is_none());
}

#[test]
fn byok_only_all_four_no_tariff_or_money() {
    let d = tempfile::tempdir().unwrap();
    let shared = vault(d.path());
    let view = || store::settings(&shared, store::Request::View).unwrap();
    for provider in [
        Provider::Openrouter,
        Provider::Sarvam,
        Provider::Openrouter,
        Provider::OllamaCloud,
    ] {
        let mut fixture = [b'X'; 32];
        let saved = store::provision(
            &shared,
            &view(),
            provider,
            None::<&str>,
            &mut fixture,
            || Ok(()),
        )
        .unwrap();
        assert!(fixture.iter().all(|b| *b == 0));
        let scope = store::setup_snapshot(&saved.vault_id, 7, saved.revision);
        assert!(store::discovery_input(&shared, provider, 7, &scope)
            .unwrap()
            .2
            .is_some());
        let obsolete: store::Request =
            serde_json::from_value(json!({"action":"configure","provider":provider,
            "mode":"cloud","model":"fixture","authorized":true,"limit_micro":100}))
            .unwrap();
        assert!(store::settings_checked(&shared, obsolete, 7, Some(&scope), || Ok(())).is_err());
        for mode in [Mode::Cloud, Mode::Hybrid] {
            let before = view();
            let snapshot = store::setup_snapshot(&before.vault_id, 7, before.revision);
            let req = store::Request::UseInChat {
                mode,
                provider,
                model: "fixture".into(),
                listing_id: "fixture".into(),
                auto_handoff: mode == Mode::Hybrid,
                tool_support: None,
                acknowledge_uncertain: false,
            };
            let active =
                store::settings_checked(&shared, req, 7, Some(&snapshot), || Ok(())).unwrap();
            assert!(
                active.manual_unpriced_authorized
                    && !active.authorized
                    && !active.dispatch_enabled
                    && active.catalog.is_empty()
            );
            assert_eq!(active.auto_handoff, mode == Mode::Hybrid);
            assert_eq!(
                store::manual_cloud_candidate(&active, "Hello"),
                mode == Mode::Cloud
            );
            let p = wire::Prepared::new(provider.target(), "fixture", "Hello", 64).unwrap();
            let public = serde_json::to_value(&active).unwrap();
            for field in ["limit_micro", "held_micro", "spent_micro", "catalog"] {
                assert!(public.get(field).is_none());
            }
            let id = format!("fixture-{}-{}", provider.id(), active.revision);
            let binding = store::reserve_manual_linked(
                &shared,
                &active,
                store::BillingScope {
                    task: "fixture",
                    sibling: None,
                },
                &id,
                &p,
            )
            .unwrap();
            assert!(binding.is_manual_unpriced() && binding.matches(&p));
            binding.record_manual_usage(Some(13), Some(4)).unwrap();
            let recorded = view();
            assert_eq!(
                (
                    recorded.manual_input_tokens_used,
                    recorded.manual_output_tokens_used
                ),
                (13, 4)
            );
            assert_eq!(
                (
                    recorded.limit_micro,
                    recorded.held_micro,
                    recorded.spent_micro
                ),
                (0, 0, 0)
            );
        }
    }
}
fn hybrid_choice(v: &Shared, mode: Mode, auto: bool) -> Result<View, String> {
    let before = store::settings(v, store::Request::View)?;
    let scope = store::setup_snapshot(&before.vault_id, 7, before.revision);
    store::settings_checked(
        v,
        store::Request::UseInChat {
            mode,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            listing_id: "fixture".into(),
            acknowledge_uncertain: false,
            auto_handoff: auto,
            tool_support: None,
        },
        7,
        Some(&scope),
        || Ok(()),
    )
}
#[test]
fn hybrid_byok_opt_in_hands_off_once_without_repeated_review() {
    for partial in [false, true] {
        hybrid_usage_case(partial);
    }
}
fn hybrid_usage_case(partial: bool) {
    store::tariff::TEST_ROWS.with(|r| r.set(Some("")));
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    let start = store::settings(&v, store::Request::View).unwrap();
    store::provision(
        &v,
        &start,
        Provider::Openrouter,
        None::<&str>,
        &mut [b'X'; 32],
        || Ok(()),
    )
    .unwrap();
    let c = CancellationToken::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let make = || planning_gateway(&v, 12345, &calls, Some(VALID_PLAN));
    let run =
        |g: &Gateway, raw: &str| g.workflow_checkpoint(&Session::in_memory().unwrap(), raw, &c);
    let local = make().with_review(|_, _| panic!("unexpected review"));
    run(&local, "What is 2 + 2?").unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(hybrid_choice(&v, Mode::Cloud, true).is_err());
    hybrid_choice(&v, Mode::Cloud, false).unwrap();
    assert!(run(&make(), PLAN_RAW).is_err()); // no local executor in Cloud mode
    let manual = hybrid_choice(&v, Mode::Hybrid, false).unwrap();
    assert!(!manual.auto_handoff);
    run(
        &make().with_review(|_, _| panic!("opt-in absent")),
        PLAN_RAW,
    )
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let active = hybrid_choice(&v, Mode::Hybrid, true).unwrap();
    assert!(
        active.auto_handoff
            && active.manual_unpriced_authorized
            && !active.dispatch_enabled
            && !active.authorized
    );
    assert_eq!(active.limit_micro, 0);
    let reviewed = Arc::new(AtomicUsize::new(0));
    let seen = reviewed.clone();
    let mut g = make().with_review(move |_, _| {
        seen.fetch_add(1, Ordering::SeqCst);
        panic!("selected Hybrid handoff must not ask again")
    });
    if partial {
        g.exchange = Box::new(PlanningFixture(calls.clone(), Some(VALID_PLAN), true));
    }
    let session = Session::in_memory().unwrap();
    g.workflow_checkpoint(&session, PLAN_RAW, &c).unwrap();
    assert!(g.planner_usage().is_none(), "BYOK Hybrid must attempt Local first, not pre-plan");
    assert!(g.delivery_receipt().is_none());
    assert!(g.turn.lock().unwrap().advisory.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(reviewed.load(Ordering::SeqCst), 0);
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!(
        (
            after.manual_input_tokens_used,
            after.manual_output_tokens_used,
            after.manual_requests_used
        ),
        (0, 0, 0)
    );
    assert_eq!(after.manual_usage_unknown_requests, 0);
    assert_eq!((after.held_micro, after.spent_micro), (0, 0));
    store::tariff::TEST_ROWS.with(|r| r.set(None));
}
#[test]
fn hybrid_byok_timeout_never_retries_or_changes_provider() {
    store::tariff::TEST_ROWS.with(|r| r.set(Some("")));
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    let start = store::settings(&v, store::Request::View).unwrap();
    store::provision(
        &v,
        &start,
        Provider::Openrouter,
        None::<&str>,
        &mut [b'X'; 32],
        || Ok(()),
    )
    .unwrap();
    hybrid_choice(&v, Mode::Hybrid, true).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let g = planning_gateway(&v, 12345, &calls, None).with_review(|_, _| true);
    let c = CancellationToken::new();
    let s = Session::in_memory().unwrap();
    g.workflow_checkpoint(&s, PLAN_RAW, &c).unwrap();
    g.workflow_checkpoint(&s, PLAN_RAW, &c).unwrap();
    assert!(g.turn.lock().unwrap().checkpoint_valid);
    assert_eq!(calls.load(Ordering::SeqCst), 0, "BYOK Hybrid must not pre-plan or retry");
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!(after.manual_uncertain_unacknowledged, 0);
    assert!(
        after.provider == Provider::Openrouter
            && after.manual_unpriced_authorized
            && after.auto_handoff
    );
    let replacement = planning_gateway(&v, 12345, &calls, Some(VALID_PLAN))
        .with_review(|_, _| panic!("no retry"));
    replacement
        .workflow_checkpoint(&Session::in_memory().unwrap(), PLAN_RAW, &c)
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(hybrid_choice(&v, Mode::Hybrid, true).is_ok());
    store::tariff::TEST_ROWS.with(|r| r.set(None));
}

const PLAN_RAW: &str = "Implement code and write solar to work.txt";
const VALID_PLAN: &str =
    r#"{"workflow":"coding","steps":["inspect","dependencies","coverage","verify"]}"#;
fn planning_policy(v: &Shared, limit: u64) -> View {
    let config:store::Request=serde_json::from_value(json!({"action":"configure","mode":"hybrid","permission":"auto","model":"fixture-cloud","provider":"openrouter","authorized":true,"limit_micro":limit,"assist_workflows":true})).unwrap();
    store::settings(v, config).unwrap()
}
struct PlanningFixture(Arc<AtomicUsize>, Option<&'static str>, bool);
impl Exchange for PlanningFixture {
    fn invoke(
        &self,
        p: wire::Prepared,
        c: wire::Consent,
        b: Option<&store::Binding>,
        _: &CancellationToken,
    ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
        let binding = b.unwrap();
        assert!(binding.current() && binding.matches(&p));
        assert_eq!(p.payload(), c.authorized_body);
        assert_eq!(
            p.payload(),
            wire::Prepared::new(
                wire::Target::OpenRouter,
                "fixture-cloud",
                &Advisory::prompt(route::Workflow::Coding, PLAN_RAW),
                PLAN_LIMIT
            )
            .unwrap()
            .payload()
        );
        self.0.fetch_add(1, Ordering::SeqCst);
        let text = self.1.ok_or(wire::Error::Timeout)?;
        let mut reply = json!({"model":"fixture-cloud","choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}],"usage":{"prompt_tokens":90,"completion_tokens":17}});
        if self.2 {
            reply["usage"]
                .as_object_mut()
                .unwrap()
                .remove("completion_tokens");
        }
        Ok((
            wire::decode(p.target(), reply.to_string().as_bytes())?,
            if binding.is_manual_unpriced() {
                None
            } else {
                Some(1)
            },
        ))
    }
}
fn planning_gateway(
    v: &Shared,
    port: u16,
    calls: &Arc<AtomicUsize>,
    text: Option<&'static str>,
) -> Gateway {
    let mut g = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("test-model", port).unwrap()),
        v.clone(),
        "workflow-scope".into(),
    )
    .unwrap();
    g.exchange = Box::new(PlanningFixture(calls.clone(), text, false));
    g
}
#[test]
fn workflow_exact_preview_then_local_harness_only() {
    workflow_executor_case(false);
}
#[test]
fn hybrid_byok_plan_returns_to_local_executor_once() {
    workflow_executor_case(true);
}
fn workflow_executor_case(byok: bool) {
    store::tariff::TEST_ROWS.with(|c| {
        c.set(Some(if byok {
            ""
        } else {
            "openrouter|fixture-cloud|1|1|8192|100|999"
        }))
    });
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    if byok {
        let start = store::settings(&v, store::Request::View).unwrap();
        store::provision(
            &v,
            &start,
            Provider::Openrouter,
            None::<&str>,
            &mut [b'X'; 32],
            || Ok(()),
        )
        .unwrap();
    } else {
        assert!(!setup(&v).assist_workflows);
    }
    let c = CancellationToken::new();
    let mut s = Session::in_memory().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let (port, rx) = local_tool_fixture(2);
    let asks = Arc::new(AtomicUsize::new(0));
    let reviewed = asks.clone();
    let g=Arc::new(planning_gateway(&v,port,&calls,Some(VALID_PLAN)).with_review(move|preview,_|{
        reviewed.fetch_add(1,Ordering::SeqCst);
        assert_eq!(preview.maximum,if byok {None} else {Some(9)});
        assert_eq!(preview.cost_unknown, byok);
        let payload:serde_json::Value=serde_json::from_str(&preview.payload).unwrap();
        assert_eq!(payload["messages"],json!([{"role":"user","content":Advisory::prompt(route::Workflow::Coding,PLAN_RAW)}]));
        assert!(payload.get("tools").is_none() && !preview.payload.contains("PRIVATE"));
        true
    }));
    g.workflow_checkpoint(&s, PLAN_RAW, &c).unwrap();
    assert_eq!(asks.load(Ordering::SeqCst), 0);
    if byok {
        assert!(hybrid_choice(&v, Mode::Hybrid, true).unwrap().auto_handoff);
    } else {
        assert!(planning_policy(&v, 100).assist_workflows);
    }
    let work = d.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let caps = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::Workspace,
        Capability::FileRead,
        Capability::FileWrite,
    ]);
    let h = HarnessBuilder::new(Arc::new(LocalExecutionBroker::new(
        RootedFs::new(&work).unwrap(),
        Vec::<String>::new(),
    )))
    .unwrap()
    .register_model(g.clone())
    .unwrap()
    .permission_provider(Arc::new(Allowed))
    .confirmation_provider(Arc::new(Allowed))
    .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
        granted: caps.clone(),
    }))
    .build();
    let opts = RunOptions {
        provider: g.id().into(),
        model: "test-model".into(),
        explicit_level: Some(ExecutionLevel::L2),
        capabilities: caps,
        ..Default::default()
    };
    g.workflow_checkpoint(&s, PLAN_RAW, &c).unwrap();
    assert_eq!(s.events().len(), 1);
    assert!(!work.join("work.txt").exists());
    let result = h
        .run_in_session(&mut s, &format!("PRIVATE context\n{PLAN_RAW}"), &opts, &c)
        .unwrap();
    assert_eq!(result.tool_calls, 1);
    assert_eq!(std::fs::read(work.join("work.txt")).unwrap(), b"solar");
    let local = rx.recv_timeout(Duration::from_secs(3)).unwrap();
    if byok {
        assert!(local.contains("PRIVATE") && local.contains(PLAN_RAW));
    } else {
        assert!(
            local.contains("PRIVATE")
                && local.contains("check dependencies")
                && local.contains("check completeness")
        );
    }
    assert!(!rx
        .recv_timeout(Duration::from_secs(3))
        .unwrap()
        .contains("Optional review priorities"));
    assert!(g.delivered_model().is_none());
    if byok {
        g.workflow_checkpoint(&s, PLAN_RAW, &c).unwrap();
        assert!(g.turn.lock().unwrap().checkpoint_valid);
    } else {
        assert!(g.workflow_checkpoint(&s, PLAN_RAW, &c).is_err());
        assert!(!g.turn.lock().unwrap().checkpoint_valid);
    }
    let retry = planning_gateway(&v, port, &calls, Some(VALID_PLAN))
        .with_review(|_, _| panic!("duplicate review"));
    if byok {
        retry
            .workflow_checkpoint(&Session::in_memory().unwrap(), PLAN_RAW, &c)
            .unwrap();
    } else {
        assert!(retry
            .workflow_checkpoint(&Session::in_memory().unwrap(), PLAN_RAW, &c)
            .is_err());
    }
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!(
        (after.held_micro, after.spent_micro),
        (0, if byok { 0 } else { 1 })
    );
    if byok {
        assert_eq!(
            (
                after.manual_input_tokens_used,
                after.manual_output_tokens_used,
                after.manual_requests_used
            ),
            (0, 0, 0)
        );
    }
    assert_eq!(
        (asks.load(Ordering::SeqCst), calls.load(Ordering::SeqCst)),
        (if byok { 0 } else { 1 }, if byok { 0 } else { 1 })
    );
    store::tariff::TEST_ROWS.with(|c| c.set(None));
    println!("Controlled planner fixture=1; BYOK selected-route reviews=0, priced-route reviews=1; loopback local model + real Harness writes=1, live cloud traffic=0");
}
#[test]
fn workflow_denial_revocation_malformed_and_uncertain_cost_stop_execution() {
    store::tariff::TEST_ROWS.with(|c| c.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    let calls = Arc::new(AtomicUsize::new(0));
    let c = CancellationToken::new();
    let s = Session::in_memory().unwrap();
    let make = || planning_gateway(&v, 12345, &calls, None);
    configure(&v, Mode::Cloud);
    assert!(make().workflow_checkpoint(&s, PLAN_RAW, &c).is_err());
    assert!(make().local_checkpoint(&s).is_err());
    planning_policy(&v, 8);
    assert!(make()
        .with_review(|_, _| panic!())
        .workflow_checkpoint(&s, PLAN_RAW, &c)
        .is_err());
    planning_policy(&v, 100);
    assert!(make()
        .with_review(|_, _| false)
        .workflow_checkpoint(&s, PLAN_RAW, &c)
        .is_err());
    let shared = v.clone();
    assert!(make()
        .with_review(move |_, _| {
            store::settings(
                &shared,
                store::Request::Revoke {
                    provider: Provider::Openrouter,
                },
            )
            .unwrap();
            true
        })
        .workflow_checkpoint(&s, PLAN_RAW, &c)
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    setup(&v);
    planning_policy(&v, 100);
    let mut malformed = planning_gateway(
        &v,
        12345,
        &calls,
        Some(r#"{"workflow":"coding","steps":["inspect","scope","verify"],"arguments":{}}"#),
    )
    .with_review(|_, _| true);
    malformed.scope = "malformed".into();
    assert!(malformed.workflow_checkpoint(&s, PLAN_RAW, &c).is_err());
    assert!(malformed.checkpoint(&s).is_err());
    assert!(make()
        .with_review(|_, _| true)
        .workflow_checkpoint(&s, PLAN_RAW, &c)
        .is_err());
    let retry = make().with_review(|_, _| panic!("unresolved charge"));
    assert!(retry
        .workflow_checkpoint(&Session::in_memory().unwrap(), "Implement code again", &c)
        .is_err());
    assert!(!retry.turn.lock().unwrap().checkpoint_valid);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((after.held_micro, after.spent_micro), (9, 1));
    store::tariff::TEST_ROWS.with(|c| c.set(None));
}
#[test]
fn workflow_closed_schema_and_scope() {
    use route::Workflow::*;
    for (text, kind) in [
        ("Open browser", Browser),
        ("Research sources", Research),
        (PLAN_RAW, Coding),
        ("Create a document", Document),
        ("Open desktop application", Desktop),
    ] {
        assert_eq!(route::Workflow::classify(text), Some(kind));
    }
    for text in [
        "resume research",
        "no cloud coding",
        "hello",
        "[attached file: report]",
    ] {
        assert_eq!(route::Workflow::classify(text), None);
    }
    assert!(Advisory::parse(VALID_PLAN, Coding).is_ok());
    for invalid in [
        VALID_PLAN.replace("coding", "desktop"),
        VALID_PLAN.replace("dependencies", "fs.write"),
        VALID_PLAN.replace("dependencies", "coverage"),
        VALID_PLAN.replace("inspect", "outline"),
        VALID_PLAN.replace("verify", "scope"),
        VALID_PLAN.replace("\"coverage\"", "{\"coverage\":null}"),
        VALID_PLAN.replacen('{', "{\"workflow\":\"coding\",", 1),
        format!("{VALID_PLAN} extra"),
        format!("{VALID_PLAN}{}", " ".repeat(PLAN_BYTES)),
    ] {
        assert!(Advisory::parse(&invalid, Coding).is_err(), "{invalid}");
    }
}

#[test]
fn workflow_keywords_without_action_do_not_offer_or_dispatch_cloud_planning() {
    store::tariff::TEST_ROWS.with(|c| c.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    planning_policy(&v, 100);
    let calls = Arc::new(AtomicUsize::new(0));
    let asks = Arc::new(AtomicUsize::new(0));
    for raw in [
        "What does HTTP mean?",
        "What does the word compare mean?",
        "What does research mean?",
    ] {
        let reviewed = asks.clone();
        let gateway =
            planning_gateway(&v, 12345, &calls, Some(VALID_PLAN)).with_review(move |_, _| {
                reviewed.fetch_add(1, Ordering::SeqCst);
                true
            });
        let session = Session::in_memory().unwrap();
        gateway
            .workflow_checkpoint(&session, raw, &CancellationToken::new())
            .unwrap();
        assert!(gateway.turn.lock().unwrap().checkpoint_valid, "{raw}");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(asks.load(Ordering::SeqCst), 0);
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((after.held_micro, after.spent_micro), (0, 0));
    store::tariff::TEST_ROWS.with(|c| c.set(None));
}

#[test]
fn paid_planning_is_not_repeated_after_task_capture() {
    store::tariff::TEST_ROWS.with(|r| r.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    setup(&v);
    planning_policy(&v, 100);
    let calls = Arc::new(AtomicUsize::new(0));
    let c = CancellationToken::new();
    let mut original = planning_gateway(&v, 9011, &calls, Some(VALID_PLAN))
        .with_thread("shared-thread", 1, None)
        .with_review(|_, _| true);
    original.scope = "conversation:shared-thread".to_owned();
    original
        .workflow_checkpoint(&Session::in_memory().unwrap(), PLAN_RAW, &c)
        .unwrap();
    let mut resumed = planning_gateway(&v, 9011, &calls, Some(VALID_PLAN))
        .with_thread("shared-thread", 2, None)
        .with_review(|_, _| panic!("must not re-offer a settled plan"));
    resumed.scope = "newly-captured-task".to_owned();
    assert!(resumed
        .workflow_checkpoint(&Session::in_memory().unwrap(), PLAN_RAW, &c)
        .is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    store::tariff::TEST_ROWS.with(|r| r.set(None));
}

#[test]
fn typed_privacy_veto_blocks_both_offer_types_without_spend() {
    store::tariff::TEST_ROWS.with(|c| c.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    planning_policy(&v, 100);
    let calls = Arc::new(AtomicUsize::new(0));
    for raw in [
        "Keep this local: refactor the repository",
        "Write a report. Don’t send it.",
        "Research websites without using the cloud",
    ] {
        for plan in [false, true] {
            let g = planning_gateway(&v, 12345, &calls, Some(VALID_PLAN))
                .with_review(|_, _| panic!("unexpected offer"));
            let s = Session::in_memory().unwrap();
            if plan {
                g.workflow_checkpoint(&s, raw, &CancellationToken::new())
                    .unwrap();
            } else {
                g.direct_checkpoint(&s, raw, raw).unwrap();
            }
            let t = g.turn.lock().unwrap();
            assert!(t.offer.is_none() && t.advisory.is_none() && t.direct.is_none());
        }
    }
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!(
        (
            after.held_micro,
            after.spent_micro,
            calls.load(Ordering::SeqCst)
        ),
        (0, 0, 0)
    );
    store::tariff::TEST_ROWS.with(|c| c.set(None));
}
#[test]
fn tab_lookup_real_harness_no_provider_or_stored_page() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let calls = Arc::new(AtomicUsize::new(0));
    let g = Arc::new(planning_gateway(&v, 12345, &calls, None));
    let caps = CapabilitySet::from_slice(&[Capability::Model]);
    let h = HarnessBuilder::new(Arc::new(LocalExecutionBroker::new(
        RootedFs::new(d.path()).unwrap(),
        Vec::<String>::new(),
    )))
    .unwrap()
    .register_model(g.clone())
    .unwrap()
    .permission_provider(Arc::new(Allowed))
    .confirmation_provider(Arc::new(Allowed))
    .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
        granted: caps.clone(),
    }))
    .build();
    let mut opts = RunOptions {
        provider: g.id().into(),
        model: "test-model".into(),
        explicit_level: Some(ExecutionLevel::L0),
        capabilities: caps,
        tools_veto: true,
        web_lane_veto: true,
        ..Default::default()
    };
    opts.memory.write_conversation = false;
    opts.memory.max_context_bytes = 0;
    opts.memory.scopes.clear();
    let pages = vec![
        (3, "PRIVATE-BODY cost cost".into(), true),
        (1, "not here".into(), false),
    ];
    let mut s = Session::in_memory().unwrap();
    let c = CancellationToken::new();
    let out = h
        .run_tab_find(&mut s, "Find: cost", &pages, &opts, &c)
        .unwrap();
    assert!(out.output.contains("[T4] 2 (excerpt only;") && out.output.ends_with("[T2] 0"));
    assert_eq!((out.tool_calls, calls.load(Ordering::SeqCst)), (0, 0));
    assert!(!format!("{:?}", s.events()).contains("PRIVATE-BODY"));
    assert!(h
        .run_tab_find(&mut s, "Find: cost", &pages, &opts, &c)
        .is_err());
    opts.memory.write_conversation = true;
    assert!(h
        .run_tab_find(
            &mut Session::in_memory().unwrap(),
            "Find: cost",
            &pages,
            &opts,
            &c
        )
        .is_err());
}

#[test]
fn interrupted_approval_never_becomes_a_clean_handoff_or_rolls_back() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let make = || {
        Gateway::new(
            LocalGateway(PaiLlamaLocalProvider::new("replacement", 12345).unwrap()),
            v.clone(),
            "approval-recovery".into(),
        )
        .unwrap()
    };
    let store = inbharat_harness_core::SessionStore::open(d.path().join("sessions")).unwrap();
    let mut s = store.create().unwrap();
    s.checkpoint().unwrap();
    let stale = store.resume(s.id()).unwrap();
    let gateway = make();
    gateway.checkpoint(&s).unwrap();
    s.append(EventData::TurnStart { turn: 1 }).unwrap();
    s.append(EventData::ApprovalAsked {
        request_id: "review-1".into(),
        actor: "fixture".into(),
        action: "review".into(),
        risk: "unknown".into(),
    })
    .unwrap();
    assert!(gateway.checkpoint(&s).is_err());
    assert!(gateway.checkpoint(&stale).is_err());
    s.recover(8).unwrap();
    assert!(s.replay().unwrap().balanced);
    assert!(gateway.local_checkpoint(&s).is_err());
    let replacement = make();
    assert!(replacement.local_checkpoint(&s).is_err());
    assert!(replacement.checkpoint(&stale).is_err());
    assert!(!replacement.turn.lock().unwrap().checkpoint_valid);
}

#[test]
fn charge_in_sibling_scope_during_review_blocks_commit_both_ways() {
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    let policy = setup(&v);
    let gateway = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("fixture", 12345).unwrap()),
        v.clone(),
        "captured-task".into(),
    )
    .unwrap()
    .with_thread("thread", 2, None);
    for (attempt, other) in [
        ("text:r-1-1-1", "conversation:thread"),
        ("plan:current", "captured-task"),
    ] {
        let preview = || {
            store::can_reserve(
                &v,
                &policy,
                gateway.billing_scope(attempt),
                attempt,
                &payload(),
                10,
                50,
            )
        };
        preview().unwrap();
        let hold = store::reserve(&v, &policy, other, "prior", &payload(), Some(10), 50).unwrap();
        assert!(preview().is_err());
        assert!(store::reserve_linked(
            &v,
            &policy,
            gateway.billing_scope(attempt),
            attempt,
            &payload(),
            Some(10),
            50,
        )
        .is_err());
        hold.settle(3).unwrap();
        preview().unwrap();
    }
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((after.held_micro, after.spent_micro), (0, 6));
}

#[test]
fn migrated_cloud_requires_current_explicit_return_to_local() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let cloud = configure(&v, Mode::Cloud);
    assert!(store::return_to_local(&v, &cloud, || false).is_err());
    assert_eq!(
        store::settings(&v, store::Request::View).unwrap().mode,
        Mode::Cloud
    );
    let hybrid = configure(&v, Mode::Hybrid);
    assert!(store::return_to_local(&v, &cloud, || true).is_err());
    store::return_to_local(&v, &hybrid, || true).unwrap();
    let current = store::settings(&v, store::Request::View).unwrap();
    assert_eq!(current.mode, Mode::Local);
    assert!(!current.dispatch_enabled && !current.authorized);
    assert_eq!(current.permission, store::Permission::AskFirst);
    assert_eq!(
        (current.limit_micro, current.spent_micro, current.held_micro),
        (hybrid.limit_micro, hybrid.spent_micro, hybrid.held_micro)
    );
    assert!(store::return_to_local(&v, &hybrid, || true).is_err());
}

#[test]
fn eligibility_before_price_exact_pair_and_lane() {
    const RATES: &str = "openrouter|fixture-cloud|3|3|8192|100|999;openrouter|cheap|2|2|8192|100|999;openrouter|unlisted|1|1|8192|100|999";
    const CAPS: &str = "openrouter|fixture-cloud|both|8192|4096;openrouter|cheap|direct|64|512;openrouter|unlisted|both|8192|4096";
    store::tariff::TEST_ROWS.with(|r| r.set(Some(RATES)));
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    setup(&v);
    let policy = store::settings(
        &v,
        store::Request::Configure {
            mode: Mode::Hybrid,
            permission: store::Permission::Auto,
            provider: Provider::Openrouter,
            model: "fixture-cloud".into(),
            authorized: true,
            limit_micro: 100,
            assist_extended: false,
            assist_workflows: true,
            additional: vec![store::Profile {
                provider: Provider::Openrouter,
                model: "cheap".into(),
            }],
        },
    )
    .unwrap();
    let g = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("local-fixture", 12345).unwrap()),
        v.clone(),
        "ranking".into(),
    )
    .unwrap();
    let pick = |lane, text: &str, output, attempt: &str| {
        g.candidate(
            &policy,
            Tariff::catalog(),
            text,
            output,
            attempt,
            lane,
            Some(CAPS),
        )
        .map(|(selected, _, _, p)| {
            assert_eq!(p.model(), selected.model.as_str());
            selected.model
        })
    };
    use route::Lane::*;
    assert_eq!(pick(Direct, "brief", 512, "one").as_deref(), Some("cheap"));
    assert_eq!(
        pick(Direct, "long", 4096, "two").as_deref(),
        Some("fixture-cloud")
    );
    assert_eq!(
        pick(Direct, &"x".repeat(65), 512, "three").as_deref(),
        Some("fixture-cloud")
    );
    assert_eq!(
        pick(Advisory, "brief", PLAN_LIMIT, "plan:four").as_deref(),
        Some("fixture-cloud")
    );
    assert!(pick(Direct, "brief", PLAN_LIMIT, "plan:four").is_none());
    assert!(pick(Advisory, "brief", PLAN_LIMIT, "five").is_none());
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!((after.held_micro, after.spent_micro), (0, 0));
    store::tariff::TEST_ROWS.with(|r| r.set(None));
}

#[test]
fn replacement_direct_gateway_cannot_route_around_sibling_hold() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let policy = setup(&v);
    let make = || {
        Gateway::new(
            LocalGateway(PaiLlamaLocalProvider::new("replacement", 12345).unwrap()),
            v.clone(),
            "captured".into(),
        )
        .unwrap()
        .with_thread("source", 9, None)
    };
    let s = Session::in_memory().unwrap();
    for scope in ["captured", "conversation:source"] {
        let hold = store::reserve(&v, &policy, scope, "prior", &payload(), Some(10), 50).unwrap();
        let g = make();
        assert!(g.direct_checkpoint(&s, "local only", "local only").is_err());
        assert!(!g.turn.lock().unwrap().checkpoint_valid);
        assert!(g.personal_child(&s).is_err());
        hold.settle(3).unwrap();
        g.direct_checkpoint(&s, "local only", "local only").unwrap();
        assert!(g.turn.lock().unwrap().checkpoint_valid);
    }
}

#[test]
fn balanced_negative_terminal_state_is_not_a_resumable_checkpoint() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    for (outcome, reason) in [
        ("unavailable", "complete"),
        ("denied", "complete"),
        ("allowed_once", "failed"),
        ("allowed_once", "unknown"),
    ] {
        let mut s = Session::in_memory().unwrap();
        for event in [
            EventData::TurnStart { turn: 1 },
            EventData::ApprovalAsked {
                request_id: "one".into(),
                actor: "fixture".into(),
                action: "review".into(),
                risk: "unknown".into(),
            },
            EventData::ApprovalDecided {
                request_id: "one".into(),
                outcome: outcome.into(),
            },
            EventData::TurnEnd {
                reason: reason.into(),
            },
        ] {
            s.append(event).unwrap();
        }
        assert!(s.replay().unwrap().balanced);
        let g = Gateway::new(
            LocalGateway(PaiLlamaLocalProvider::new("replacement", 12345).unwrap()),
            v.clone(),
            "captured".into(),
        )
        .unwrap();
        assert!(g.local_checkpoint(&s).is_err());
        assert!(!g.turn.lock().unwrap().checkpoint_valid);
    }
}

#[test]
fn partial_answer_does_not_transfer_control_to_replacement_model() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    for finish in ["length", "error", "cancelled", "stop"] {
        let mut s = Session::in_memory().unwrap();
        for event in [
            EventData::TurnStart { turn: 1 },
            EventData::StepStart {
                turn: 1,
                step: 1,
                attempt: 1,
            },
            EventData::AssistantMessage {
                message_id: "a-1-1".into(),
                content: "partial".into(),
                finish: finish.into(),
            },
            EventData::StepEnd {
                reason: "model_complete".into(),
            },
            EventData::TurnEnd {
                reason: "complete".into(),
            },
        ] {
            s.append(event).unwrap();
        }
        assert!(s.replay().unwrap().balanced);
        let g = Gateway::new(
            LocalGateway(PaiLlamaLocalProvider::new("replacement", 12345).unwrap()),
            v.clone(),
            "scope".into(),
        )
        .unwrap();
        assert_eq!(g.local_checkpoint(&s).is_ok(), finish == "stop");
        assert_eq!(g.turn.lock().unwrap().checkpoint_valid, finish == "stop");
    }
}

#[test]
fn cancelled_local_workflow_requires_explicit_clean_checkpoint() {
    let d = tempfile::tempdir().unwrap();
    let v = vault(d.path());
    let s = Session::in_memory().unwrap();
    let g = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("test-model", 12345).unwrap()),
        v,
        "local-cancel".into(),
    )
    .unwrap();
    g.local_checkpoint(&s).unwrap();
    let parent = CancellationToken::new();
    let child = parent.child();
    parent.cancel(inbharat_harness_core::CancelCause::User);
    assert!(g.workflow_checkpoint(&s, "local only", &child).is_err());
    assert!(!g.turn.lock().unwrap().checkpoint_valid);
    g.local_checkpoint(&s).unwrap();
    assert!(g.turn.lock().unwrap().checkpoint_valid);
}

struct ChangeOnConfirm(Shared);
impl ConfirmationProvider for ChangeOnConfirm {
    fn confirm(&self, _: &ConfirmationRequest) -> HarnessResult<ConfirmationOutcome> {
        configure(&self.0, Mode::Local);
        Ok(ConfirmationOutcome::AllowedOnce)
    }
}
struct StepPermission(bool);
impl PermissionProvider for StepPermission {
    fn authorize(&self, _: &str, cap: Capability, _: &str) -> HarnessResult<PermissionDecision> {
        Ok(if self.0 && cap == Capability::FileWrite {
            PermissionDecision::Deny {
                rule_id: "fixture".into(),
                reason: "no write".into(),
            }
        } else {
            PermissionDecision::Allow
        })
    }
}
struct StepFixture(Arc<AtomicUsize>, &'static str);
impl Exchange for StepFixture {
    fn invoke(
        &self,
        p: wire::Prepared,
        c: wire::Consent,
        b: Option<&store::Binding>,
        _: &CancellationToken,
    ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
        assert!(b.is_some_and(|x| x.current() && x.matches(&p)));
        assert_eq!(p.payload(), c.authorized_body);
        assert_eq!(p.payload(), step_payload().payload());
        assert_eq!(self.0.fetch_add(1, Ordering::SeqCst), 0);
        if self.1 == "timeout" {
            return Err(wire::Error::Timeout);
        }
        let text = if self.1 == "extra" {
            r#"{"text":"draft","path":"elsewhere"}"#
        } else {
            r#"{"text":"pub const SUN: u8 = 1;"}"#
        };
        let reply = json!({"model":"fixture-cloud","choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}],"usage":{"prompt_tokens":90,"completion_tokens":17}});
        Ok((
            wire::decode(p.target(), reply.to_string().as_bytes())?,
            Some(1),
        ))
    }
}
fn step_payload() -> wire::Prepared {
    wire::Prepared::new(wire::Target::OpenRouter,"fixture-cloud","Return only a JSON object with one string field text (1..2048 UTF-8 bytes). Draft only; no actions. Public brief: Rust solar constant",512).unwrap()
}
fn exercise_step(case: &'static str) {
    store::tariff::TEST_ROWS.with(|x| x.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let v = vault(d);
    setup(&v);
    planning_policy(&v, if case.starts_with("budget") { 1 } else { 100 });
    let goal = "draft a 300 word report on solar energy";
    crate::active_task::capture(&v, goal, "conv-1");
    let task = crate::active_task::bridge_identity(&v, "conv-1")
        .unwrap()
        .unwrap();
    let root = d.join("work");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("input.txt"), "private-local-data").unwrap();
    let sessions = inbharat_harness_core::SessionStore::open(d.join("sessions")).unwrap();
    let mut s = sessions.create().unwrap();
    let journal = d
        .join("sessions")
        .join(format!("{}.jsonl", s.id().as_str()));
    let normal = matches!(case, "ok" | "budget");
    let (port, rx) = tool_fixture(
        if normal || case == "budget-write" {
            2
        } else {
            1
        },
        case,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let reviews = Arc::new(AtomicUsize::new(0));
    let asks = reviews.clone();
    let policy = v.clone();
    let mut gateway = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("test-model", port).unwrap()),
        v.clone(),
        task.clone(),
    )
    .unwrap()
    .with_thread("conv-1", 1, None)
    .with_review(move |preview, c| {
        assert_eq!(asks.fetch_add(1, Ordering::SeqCst), 0);
        assert_eq!(preview.payload.as_bytes(), step_payload().payload());
        match case {
            "stale" => std::fs::OpenOptions::new()
                .append(true)
                .open(&journal)
                .unwrap()
                .write_all(b"stale")
                .unwrap(),
            "policy" => {
                configure(&policy, Mode::Local);
            }
            "cancel" => {
                c.cancel(inbharat_harness_core::CancelCause::User);
            }
            _ => {}
        }
        case != "deny"
    });
    gateway.exchange = Box::new(StepFixture(calls.clone(), case));
    let g = Arc::new(gateway);
    let caps = CapabilitySet::from_slice(&[
        Capability::Model,
        Capability::Workspace,
        Capability::FileRead,
        Capability::FileWrite,
    ]);
    let h = HarnessBuilder::new(Arc::new(LocalExecutionBroker::new(
        RootedFs::new(&root).unwrap(),
        Vec::<String>::new(),
    )))
    .unwrap()
    .register_model(g.clone())
    .unwrap()
    .permission_provider(Arc::new(StepPermission(case == "permission")))
    .confirmation_provider(if case == "confirm-policy" {
        Arc::new(ChangeOnConfirm(v.clone()))
    } else {
        Arc::new(Allowed)
    })
    .sandbox_provider(Arc::new(LocalFenceSandboxProvider {
        granted: caps.clone(),
    }))
    .build();
    let slot = g
        .step_slot(
            "conv-1",
            "Rust solar constant",
            "draft.txt",
            || true,
            move |path, text| {
                assert_eq!((path, text), ("draft.txt", "pub const SUN: u8 = 1;"));
                case != "reject"
            },
        )
        .unwrap();
    let opts = RunOptions {
        provider: g.id().into(),
        model: "test-model".into(),
        explicit_level: Some(ExecutionLevel::L2),
        capabilities: caps,
        step_reasoning: Some(slot),
        ..Default::default()
    };
    g.local_checkpoint(&s).unwrap();
    let token = CancellationToken::new();
    let out = h.run_in_session(
        &mut s,
        "Read input.txt then prepare a solar draft",
        &opts,
        &token,
    );
    assert!(
        !root.join("work.txt").exists(),
        "{case}: unexpected model write"
    );
    if normal {
        out.unwrap();
    } else {
        assert!(out.is_err(), "{case}");
    }
    assert_eq!(
        reviews.load(Ordering::SeqCst),
        usize::from(!matches!(
            case,
            "budget" | "budget-write" | "batch" | "early-write"
        )),
        "{case}"
    );
    let sent = matches!(
        case,
        "ok" | "timeout" | "extra" | "reject" | "permission" | "confirm-policy"
    );
    assert_eq!(calls.load(Ordering::SeqCst), usize::from(sent), "{case}");
    assert_eq!(root.join("draft.txt").exists(), case == "ok");
    let after = store::settings(&v, store::Request::View).unwrap();
    assert_eq!(after.spent_micro, u64::from(sent && case != "timeout"));
    assert_eq!(after.held_micro > 0, case == "timeout");
    if sent {
        let fresh = Gateway::new(
            LocalGateway(PaiLlamaLocalProvider::new("test-model", port).unwrap()),
            v.clone(),
            task.clone(),
        )
        .unwrap()
        .with_thread("conv-1", 2, None);
        assert!(Arc::new(fresh)
            .step_slot("conv-1", "Changed brief", "new.txt", || true, |_, _| true)
            .is_err());
        assert_eq!(
            store::executor_view(
                &v,
                store::BillingScope {
                    task: &task,
                    sibling: None
                }
            )
            .is_ok(),
            case == "ok"
        );
        assert!(store::reserve(
            &v,
            &after,
            &task,
            store::STEP_KEY,
            &step_payload(),
            Some(9),
            100
        )
        .is_err());
    }
    if case == "ok" {
        assert_eq!(
            std::fs::read_to_string(root.join("draft.txt")).unwrap(),
            "pub const SUN: u8 = 1;"
        );
        let replay = sessions.resume(s.id()).unwrap();
        assert!(replay.replay().unwrap().balanced);
        assert_eq!(
            crate::active_task::bridge_identity(&v, "conv-1")
                .unwrap()
                .unwrap(),
            task
        );
        let events = replay.events();
        assert_eq!(
            events
                .iter()
                .filter(
                    |e| matches!(&e.data,EventData::ToolCall{tool_id,..} if tool_id=="fs.write")
                )
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e.data, EventData::Verification { passed: true, .. }))
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter_map(|e| if let EventData::StepStart { step, .. } = e.data {
                    Some(step)
                } else {
                    None
                })
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        let _ = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .contains("reviewed draft verified"));
    }
    store::tariff::TEST_ROWS.with(|x| x.set(None));
}
#[test]
fn step_reasoning_round_trip() {
    exercise_step("ok");
}
#[test]
fn step_reasoning_approval() {
    for case in ["deny", "cancel", "stale", "policy", "budget"] {
        exercise_step(case);
    }
}
#[test]
fn step_reasoning_holds() {
    for case in ["extra", "timeout", "reject", "permission"] {
        exercise_step(case);
    }
}

#[test]
fn step_reasoning_first_read_only() {
    exercise_step("early-write");
    exercise_step("batch");
}
#[test]
fn step_reasoning_budget_no_write() {
    exercise_step("budget-write");
}
#[test]
fn step_reasoning_confirmation_change() {
    exercise_step("confirm-policy");
}

#[test]
fn direct_limits_revoke_consent_and_price_actual_output() {
    store::tariff::TEST_ROWS.with(|c| c.set(Some("openrouter|fixture-cloud|1|1|8192|100|999")));
    let dir = tempfile::tempdir().unwrap();
    let v = vault(dir.path());
    let old = setup(&v);
    let save = |revision, output_tokens| {
        store::settings(
            &v,
            store::Request::CloudLimits {
                expected_revision: revision,
                limits: store::DirectLimits {
                    input_bytes: 50000,
                    output_tokens,
                    manual_input_tokens: 20000,
                },
            },
        )
    };
    assert!(save(old.revision, 0).is_err());
    let saved = save(old.revision, 12000).unwrap();
    assert!(!saved.authorized && !saved.manual_unpriced_authorized && !saved.dispatch_enabled);
    assert_eq!(
        (saved.limit_micro, saved.spent_micro, saved.held_micro),
        (100, 0, 0)
    );
    assert!(save(old.revision, 1000).is_err());
    assert_eq!(saved.catalog[0].standard_micro, 21);
    let approve =
        || {
            store::settings(&v, serde_json::from_value(serde_json::json!({
        "action":"configure", "mode":"cloud", "provider":"openrouter", "model":"fixture-cloud",
        "authorized":true, "limit_micro":100
    })).unwrap())
        };
    if !route::fits_direct(
        PROFILE_LIMITS,
        Provider::Openrouter,
        "fixture-cloud",
        50000,
        12000,
        None,
        false,
    ) {
        assert!(approve().is_err());
        let denied = store::settings(&v, store::Request::View).unwrap();
        assert_eq!(denied.revision, saved.revision);
        assert!(!denied.authorized && !denied.dispatch_enabled);
        assert_eq!((denied.spent_micro, denied.held_micro), (0, 0));
        configure(&v, Mode::Local);
        store::tariff::TEST_ROWS.with(|c| c.set(None));
        return;
    }
    let active = approve().unwrap();
    let mut gw = Gateway::new(
        LocalGateway(PaiLlamaLocalProvider::new("fixture", 12345).unwrap()),
        v.clone(),
        "limits".into(),
    )
    .unwrap();
    gw.work = route::Work::Brief;
    let s = Session::in_memory().unwrap();
    gw.direct_checkpoint(&s, "private context + hello", "hello")
        .unwrap();
    {
        let turn = gw.turn.lock().unwrap();
        let offer = turn.offer.as_ref().unwrap();
        assert_eq!(
            (
                offer.output,
                offer.ceiling,
                offer.exact_approval,
                offer.auto_scope
            ),
            (12000, Some(21), false, false)
        );
        assert_eq!(turn.direct.as_ref().unwrap().raw, "hello");
    }
    let hold = store::reserve(&v, &active, "another", "hold", &payload(), Some(5), 50).unwrap();
    assert!(save(active.revision, 5000).is_err());
    assert!(hold.current());
    hold.settle(3).unwrap();
    assert_eq!(save(active.revision, 5000).unwrap().spent_micro, 3);
    store::tariff::TEST_ROWS.with(|c| c.set(None));
}

#[test]
fn bridge_review_default_and_direct_allowance() {
    let d = tempfile::tempdir().unwrap();
    let owner = vault(d.path());
    let v = store::settings(&owner, store::Request::View).unwrap();
    assert!(
        v.mode == Mode::Local
            && !v.authorized
            && !v.manual_unpriced_authorized
            && !v.dispatch_enabled
    );
    assert_eq!(direct_output(128, true, None), 128);
    assert_eq!(direct_output(1024, true, None), 512);
    assert_eq!(direct_output(1024, false, None), 1024);
    let profile = Some("openrouter|wide|direct|131072|12000");
    let cap = direct_output(12000, true, profile);
    assert_eq!(cap, 12000);
    assert!(route::fits_direct(
        profile,
        Provider::Openrouter,
        "wide",
        50,
        cap,
        Some(2048),
        true
    ));
    assert!(!route::fits_direct(
        profile,
        Provider::Openrouter,
        "wide",
        50,
        cap + 1,
        Some(2048),
        true
    ));
    assert!(!route::fits_direct(
        profile,
        Provider::Openrouter,
        "other",
        50,
        cap,
        None,
        false
    ));
}

#[test]
fn cloud_text_manual_byok_without_local_gateway() {
    hosted_text_case(Provider::Openrouter);
}
#[test]
fn ollama_cloud_direct_byok_receipt_and_key_clear() {
    hosted_text_case(Provider::OllamaCloud);
}
fn hosted_text_case(provider: Provider) {
    for counts in [
        [Some(7), Some(2)],
        [None, None],
        [Some(7), None],
        [None, Some(2)],
        [Some(0), Some(0)],
    ] {
        hosted_usage_case(provider, counts);
    }
}
fn hosted_usage_case(provider: Provider, counts: [Option<u64>; 2]) {
    struct DirectMock(Provider, [Option<u64>; 2], Arc<AtomicUsize>);
    impl Exchange for DirectMock {
        fn invoke(
            &self,
            p: wire::Prepared,
            c: wire::Consent,
            b: Option<&store::Binding>,
            _: &CancellationToken,
        ) -> Result<(wire::Reply, Option<u64>), wire::Error> {
            assert_eq!(p.target(), self.0.target());
            assert!(b.is_some_and(|a| a.is_manual_unpriced() && a.matches(&p)));
            assert_eq!(p.payload(), c.authorized_body);
            let body: serde_json::Value = serde_json::from_slice(p.payload()).unwrap();
            assert_eq!(
                body["messages"],
                json!([{"role":"user","content":"Explain gravity."}])
            );
            assert!(
                body.get("max_tokens").is_none() && body.get("max_completion_tokens").is_none()
            );
            assert!(body.get("tools").is_none());
            assert_eq!(self.2.fetch_add(1, Ordering::SeqCst), 0);
            let mut reply = json!({"model":"fixture-cloud","choices":[{"index":0,"message":{"role":"assistant","content":"Attraction."},"finish_reason":"stop"}]});
            if let Some(n) = self.1[0] {
                reply["usage"]["prompt_tokens"] = json!(n);
            }
            if let Some(n) = self.1[1] {
                reply["usage"]["completion_tokens"] = json!(n);
            }
            Ok((
                wire::decode(p.target(), reply.to_string().as_bytes())?,
                None,
            ))
        }
    }
    let d = tempfile::tempdir().unwrap();
    let shared = vault(d.path());
    let start = store::settings(&shared, store::Request::View).unwrap();
    assert!(Gateway::cloud_only(
        shared.clone(),
        "task".into(),
        &start.vault_id,
        start.revision
    )
    .is_err());
    let mut synthetic = vec![b'X'; 32];
    store::provision(
        &shared,
        &start,
        provider,
        "fixture-cloud",
        &mut synthetic,
        || Ok(()),
    )
    .unwrap();
    assert!(synthetic.iter().all(|b| *b == 0));
    let enabled = store::settings(
        &shared,
        store::Request::UseInChat {
            provider,
            model: "fixture-cloud".into(),
            mode: Mode::Cloud,
            listing_id: "mock".into(),
            auto_handoff: false,
            tool_support: None,
            acknowledge_uncertain: false,
        },
    )
    .unwrap();
    let reviews = Arc::new(AtomicUsize::new(0));
    let seen = reviews.clone();
    let mut g = Gateway::cloud_only(
        shared.clone(),
        "task".into(),
        &enabled.vault_id,
        enabled.revision,
    )
    .unwrap()
    .with_review(move |p, _| {
        assert_eq!(p.provider, provider.id());
        assert!(p.output_token_limit.is_none() && p.request_limit.is_none());
        assert!(p.cost_unknown && p.maximum.is_none() && !p.payload.contains("HISTORY_MARKER"));
        assert!(!p.payload.contains(&"X".repeat(32)));
        seen.fetch_add(1, Ordering::SeqCst);
        true
    });
    assert!(g.local.is_none());
    let calls = Arc::new(AtomicUsize::new(0));
    g.exchange = Box::new(DirectMock(provider, counts, calls.clone()));
    let model = Arc::new(g);
    let h = HarnessBuilder::local_embedded(d.path())
        .unwrap()
        .register_model(model.clone())
        .unwrap()
        .build();
    let opts = RunOptions {
        provider: model.id().into(),
        model: enabled.model.clone(),
        tools_veto: true,
        web_lane_veto: true,
        capabilities: CapabilitySet::from_slice(&[Capability::Model]),
        explicit_level: Some(ExecutionLevel::L0),
        recovery_attempts: 0,
        corrective_retries: 0,
        web_attempt_retries: 0,
        ..Default::default()
    };
    let mut session = Session::in_memory().unwrap();
    let prompt = "HISTORY_MARKER\nExplain gravity.";
    model
        .direct_checkpoint(&session, prompt, "Explain gravity.")
        .unwrap();
    let result = h
        .run_in_session(&mut session, prompt, &opts, &CancellationToken::new())
        .unwrap();
    assert_eq!(result.output, "Attraction.");
    assert_eq!(result.tool_calls, 0);
    assert_eq!(
        model.delivery_receipt(),
        Some((format!("{}:fixture-cloud", provider.id()), counts))
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(reviews.load(Ordering::SeqCst), 0);
    let after = store::settings(&shared, store::Request::View).unwrap();
    assert_eq!(after.manual_requests_used, 1);
    assert_eq!(
        [
            after.manual_input_tokens_used,
            after.manual_output_tokens_used
        ],
        counts.map(|n| n.unwrap_or_default())
    );
    assert_eq!(
        after.manual_usage_unknown_requests,
        u64::from(counts.contains(&None))
    );
    assert_eq!(after.manual_uncertain_unacknowledged, 0);
    if provider == Provider::OllamaCloud {
        let cleared = store::settings(&shared, store::Request::Revoke { provider }).unwrap();
        assert!(!cleared.manual_unpriced_authorized && !cleared.connected.contains(&provider));
        assert!(cleared.mode == Mode::Cloud);
        let scope = store::setup_snapshot(&cleared.vault_id, 7, cleared.revision);
        assert!(store::discovery_input(&shared, provider, 7, &scope).is_err());
        assert!(store::discovery_input(&shared, Provider::Ollama, 7, &scope)
            .unwrap()
            .2
            .is_none());
    }
}

#[test]
fn rc09_rejected_text_does_not_block_next_turn() {
    struct RejectOnce(Arc<AtomicUsize>);
    impl Exchange for RejectOnce {
        fn invoke(&self, p: wire::Prepared, _: wire::Consent, b: Option<&store::Binding>,
                  _: &CancellationToken) -> Result<(wire::Reply, Option<u64>),wire::Error> {
            assert!(b.is_some_and(|v| v.matches(&p)));
            if self.0.fetch_add(1, Ordering::SeqCst)==0 {
                return Err(wire::Error::Http(400));
            }
            let reply=json!({"model":"fixture-cloud","choices":[{"index":0,
                "message":{"role":"assistant","content":"Hello."},"finish_reason":"stop"}]});
            Ok((wire::decode(p.target(),reply.to_string().as_bytes())?,None))
        }
    }
    for provider in [Provider::Sarvam,Provider::OllamaCloud,Provider::Openrouter] {
        let d=tempfile::tempdir().unwrap();
        let shared=vault(d.path());
        let start=store::settings(&shared,store::Request::View).unwrap();
        store::provision(&shared,&start,provider,"fixture-cloud",&mut [b'X';32],||Ok(())).unwrap();
        let v=store::settings(&shared,store::Request::UseInChat {
            provider,model:"fixture-cloud".into(),mode:Mode::Cloud,listing_id:"mock".into(),
            auto_handoff:false,tool_support:None,acknowledge_uncertain:false
        }).unwrap();
        let calls=Arc::new(AtomicUsize::new(0));
        let reviews=Arc::new(AtomicUsize::new(0));
        let seen=reviews.clone();
        let mut context=Gateway::cloud_only(shared.clone(),"ctx".into(),&v.vault_id,v.revision)
            .unwrap().require_context_review(true).with_review(move |preview,_| {
                assert!(preview.payload.contains("marker_729") && preview.payload.contains("double that"));
                assert!(!preview.payload.contains("\"tools\""));
                seen.fetch_add(1,Ordering::SeqCst);
                false
            });
        context.exchange=Box::new(RejectOnce(calls.clone()));
        let context=Arc::new(context);
        let harness=HarnessBuilder::local_embedded(d.path()).unwrap().register_model(context.clone()).unwrap().build();
        let mut session=Session::in_memory().unwrap();
        let prompt="double that";
        let quote=crate::continuity::quoted_followup(prompt,Some(&("marker_729".into(),"7".into()))).unwrap();
        let opts=RunOptions {
            provider:context.id().into(),model:v.model.clone(),tools_veto:true,web_lane_veto:true,
            capabilities:CapabilitySet::from_slice(&[Capability::Model]),
            explicit_level:Some(ExecutionLevel::L0),recovery_attempts:0,corrective_retries:0,
            web_attempt_retries:0,..Default::default()
        };
        context.direct_checkpoint(&session,prompt,&quote).unwrap();
        assert!(harness.run_in_session(&mut session,prompt,&opts,&CancellationToken::new()).is_err());
        assert_eq!(reviews.load(Ordering::SeqCst),1);
        assert_eq!(calls.load(Ordering::SeqCst),0);
        for (i,raw) in ["is it raining in delhi tdy","hi"].iter().enumerate() {
            let mut g=Gateway::cloud_only(shared.clone(),"task".into(),&v.vault_id,v.revision)
                .unwrap().with_review(|_,_|true);
            g.exchange=Box::new(RejectOnce(calls.clone()));
            let model=Arc::new(g);
            let harness=HarnessBuilder::local_embedded(d.path()).unwrap().register_model(model.clone()).unwrap().build();
            let opts=RunOptions {
                provider:model.id().into(),model:v.model.clone(),tools_veto:true,web_lane_veto:true,
                capabilities:CapabilitySet::from_slice(&[Capability::Model]),
                explicit_level:Some(ExecutionLevel::L0),recovery_attempts:0,corrective_retries:0,
                web_attempt_retries:0,..Default::default()
            };
            let mut session=Session::in_memory().unwrap();
            model.direct_checkpoint(&session,raw,raw).unwrap();
            let res=harness.run_in_session(&mut session,raw,&opts,&CancellationToken::new());
            if i==0 {
                assert!(res.err().unwrap().to_string().contains("400"));
            } else {
                assert_eq!(res.unwrap().output,"Hello.");
            }
            assert_eq!(calls.load(Ordering::SeqCst),i+1);
        }
        let end=store::settings(&shared,store::Request::View).unwrap();
        assert_eq!((end.manual_unsettled,end.manual_uncertain_unacknowledged),(0,0));
    }
}
