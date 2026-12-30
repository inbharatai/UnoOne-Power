//! Inert structured cloud BYOK adapter. No registration, IPC or default authority.
use super::{store, wire, GuardedBinding};
use inbharat_harness_core::CancellationToken;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;
use wire::sb22_codec::Decoded;

const HELD: &str = "Structured round requires reconciliation";

fn exchange_error(error: wire::Error) -> &'static str {
    match error {
        wire::Error::Http(401) => "provider rejected the API key (HTTP 401)",
        wire::Error::Http(403) => "provider denied access (HTTP 403)",
        wire::Error::Http(404) => "provider model or endpoint not found (HTTP 404)",
        wire::Error::Http(429) => "provider rate-limited or out of quota (HTTP 429)",
        wire::Error::Http(400) => "provider rejected the request (HTTP 400)",
        wire::Error::Http(_) => "provider returned an HTTP error",
        wire::Error::Timeout => "provider request timed out",
        wire::Error::Network => "provider network error",
        wire::Error::UnsafeDns => "provider endpoint did not resolve to a safe public address",
        wire::Error::Protocol | wire::Error::ProtocolStage(_) => "provider response could not be decoded",
        wire::Error::Denied => "provider request denied by local policy",
        wire::Error::Cancelled => "provider request cancelled",
        wire::Error::TooLarge => "provider response was too large",
        wire::Error::InvalidInput => "provider request was invalid",
        wire::Error::IsolationRequired => "provider isolation is required",
        wire::Error::Busy => "provider request already in progress",
    }
}

/// Pinned by the host, never inferred from the provider, billing rows or caller text.
#[derive(Clone)]
pub(crate) struct Run {
    pub task: String,
    pub conversation: String,
    pub run: u64,
    pub epoch: u64,
    pub view: store::View,
}

/// Trusted backend only. No implementation here. Every method must verify the
/// same live owner, lock epoch, task/run, policy and journal lineage. An unresolved
/// claim (including crash, cancellation or failed billing) must block progression
/// and replay, independently of billing reconciliation.
pub(crate) trait TrustedRun: Send + Sync {
    /// Require explicit single-use approval of this exact payload, model, limits
    /// and tool manifest; verify capability and durably claim the next numbered
    /// round in the verified task journal. Return the original reviewed consent.
    fn approve_and_claim(
        &self,
        run: &Run,
        request: &wire::Prepared,
        allowed: &[(String, String)],
        cancel: &CancellationToken,
    ) -> Result<(u64, wire::Consent), ()>;
    fn current(&self, run: &Run, round: u64) -> bool;
    /// Atomically reverify the claim and persist one possible POST entry before
    /// returning success. A second entry or stale approval must fail.
    fn enter_post(&self, run: &Run, round: u64, body_digest: &str) -> Result<(), ()>;
    /// Verify and durably commit this specific entered round before release.
    /// This does not authorize any tool execution or subsequent round.
    fn rejected(&self,_run:&Run,_round:u64)->Result<(),()>{ Err(()) }
    fn commit(&self, run: &Run, round: u64, reply: &Decoded) -> Result<(), ()>;
    /// Persist the backend return before any deferred Local token callback.
    fn returned(&self, _out: &inbharat_harness_core::RunOutcome) -> Result<(), ()> { Ok(()) }
}

struct NativeRounds {
    pub shared: store::Shared,
    pub run: Run,
    pub trusted: Arc<dyn TrustedRun>,
}

impl wire::sb22_gateway::Exchange for NativeRounds {
    fn exchange(
        &self,
        mut p: wire::Prepared,
        allowed: &[(String, String)],
        cancel: &CancellationToken,
    ) -> Result<Decoded, &'static str> {
        let run = &self.run;
        let v = &run.view;
        if cancel.is_cancelled() {
            return Err("Structured round not authorized: cancelled");
        }
        if !store::manual_byok_auto_scope(v) {
            return Err("Structured round not authorized: manual BYOK scope or mode changed");
        }
        if run.run == 0
            || run.task.trim().is_empty()
            || run.conversation.trim().is_empty()
            || run.conversation.len() > 512
        {
            return Err("Structured round not authorized: invalid run identity");
        }
        if !matches!(
            p.target(),
            wire::Target::OpenRouter
                | wire::Target::OllamaCloud
                | wire::Target::Sarvam
        ) {
            return Err("Structured round not authorized: provider target not allowed");
        }
        if p.target() != v.provider.target() {
            return Err("Structured round not authorized: provider target changed");
        }
        if p.model() != v.model {
            return Err("Structured round not authorized: model changed");
        }
        if !v.manual_unpriced_authorized {
            return Err("Structured round not authorized: manual BYOK authorization missing");
        }
        if v.authorized {
            return Err("Structured round not authorized: priced authorization is active");
        }
        let (round, consent) = self
            .trusted
            .approve_and_claim(run, &p, allowed, cancel)
            .map_err(|_| "Structured round not authorized: approval claim failed")?;
        let current = || !cancel.is_cancelled() && self.trusted.current(run, round);
        let deadline = consent.deadline;
        if round == 0 {
            return Err("Structured round not authorized: invalid round");
        }
        if consent.target != p.target() {
            return Err("Structured round not authorized: consent target changed");
        }
        if consent.authorized_body != p.payload() {
            return Err("Structured round not authorized: consent body changed");
        }
        if !current() {
            return Err("Structured round not authorized: approval no longer current");
        }
        if Instant::now() >= deadline {
            return Err("Structured round not authorized: consent expired");
        }
        let digest = store::digest(p.payload());
        let scope = store::BillingScope {
            task: &run.task,
            sibling: Some(&run.conversation),
        };
        let attempt = format!("sb22:{}:{}:{round}", store::process_nonce(), run.run);
        let binding = store::reserve_manual_linked_conversation(&self.shared, v, scope, &attempt, &p, Some(&run.conversation))
            .map_err(|error| {
                if error.contains("Reconcile") {
                    "Reconcile the previous attempt in Providers: check the acknowledgement box and click Use in Chat"
                } else if error.contains("Duplicate attempt") {
                    "Provider attempt already exists; reload settings"
                } else if error.contains("limits") || error.contains("model binding") {
                    "Manual BYOK limits or model binding no longer match"
                } else {
                    HELD
                }
            })?;
        let live = || current() && binding.current();
        let send = || {
            if !binding.is_manual_unpriced() || !binding.matches(&p) || !live() {
                return Err(wire::Error::Denied);
            }
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| wire::Error::Network)?;
            rt.block_on(async {
                let (_tx, rx) = tokio::sync::oneshot::channel();
                let guarded = GuardedBinding { binding: &binding, current: &current, cancel };
                let post = wire::send_decoded_ref(&mut p, consent, None, Some(&guarded), rx,
                    || {
                        if !live() || Instant::now() >= deadline { return Err(wire::Error::Denied); }
                        self.trusted.enter_post(run, round, &digest).map_err(|_| wire::Error::Denied)?;
                        if !live() || Instant::now() >= deadline { return Err(wire::Error::Denied); }
                        Ok(())
                    },
                    |request, body| {
                        let decoded = wire::sb22_codec::decode(body, request.model(), allowed);
                        decoded.map_err(|_| wire::Error::Protocol)
                    },
                );
                tokio::select! {
                    biased;
                    _ = async { while live() { tokio::time::sleep(Duration::from_millis(200)).await; } } => Err(wire::Error::Cancelled),
                    result = post => result,
                }
            })
        };
        // The desktop host may already be on a Tokio worker. Never nest runtimes.
        let result = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .spawn_scoped(scope, send)
                .ok()
                .and_then(|worker| worker.join().ok())
        });
        let reply = match result {
            Some(Ok(reply)) => reply,
            Some(Err(error)) => {
                // Fixed, nonsecret error category only; never provider bytes or keys.
                binding.finish_manual_error(&error).map_err(|_| HELD)?;
                if wire::error_is_definitive_rejection(&error) {
                    self.trusted.rejected(run,round).map_err(|_|HELD)?;
                }
                if matches!(error, wire::Error::Http(400)) && v.provider == store::Provider::Sarvam {
                    return Err("Sarvam rejected the request (HTTP 400). Check model access, provisioned capacity and request settings");
                }
                return Err(exchange_error(error));
            }
            None => {
                let _ = binding.mark_manual_uncertain();
                return Err(HELD);
            }
        };
        if !live() {
            let _ = binding.mark_manual_uncertain_with_usage(reply.input, reply.output);
            return Err(HELD);
        }
        binding
            .record_manual_usage(reply.input, reply.output)
            .map_err(|_| HELD)?;
        // Settling invalidates binding.current(); authority remains independent.
        if !current() || self.trusted.commit(run, round, &reply).is_err() || cancel.is_cancelled() {
            return Err(HELD);
        }
        Ok(reply)
    }
}

/// Only a native owner of BOTH the exact authorization and the task journal
/// can call this. Do not use a Frontend DTO or G09R's flag-only review here.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_admitted<T>(
    shared: store::Shared,
    run: Run,
    host: Arc<T>,
    builder: inbharat_harness_core::HarnessBuilder,
    local: Option<(Arc<dyn inbharat_harness_core::ModelProvider>, String)>,
    session: &mut inbharat_harness_core::Session,
    prompt: &str,
    raw: &str,
    options: &inbharat_harness_core::RunOptions,
    cancel: &CancellationToken,
    admitted_output: u32,
) -> inbharat_harness_core::HarnessResult<inbharat_harness_core::RunOutcome>
where
    T: TrustedRun
        + wire::sb22_gateway::Scope
        + inbharat_harness_core::runtime::StructuredRunAuthorizer
        + 'static,
{
    run_admitted_with_emitter(
        shared,
        run,
        host,
        builder,
        local,
        session,
        prompt,
        raw,
        options,
        cancel,
        admitted_output,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_admitted_with_emitter<T>(
    shared: store::Shared,
    run: Run,
    host: Arc<T>,
    builder: inbharat_harness_core::HarnessBuilder,
    local: Option<(Arc<dyn inbharat_harness_core::ModelProvider>, String)>,
    session: &mut inbharat_harness_core::Session,
    prompt: &str,
    raw: &str,
    options: &inbharat_harness_core::RunOptions,
    cancel: &CancellationToken,
    admitted_output: u32,
    token_emitter: Option<Arc<dyn Fn(&str) + Send + Sync>>,
) -> inbharat_harness_core::HarnessResult<inbharat_harness_core::RunOutcome>
where
    T: TrustedRun
        + wire::sb22_gateway::Scope
        + inbharat_harness_core::runtime::StructuredRunAuthorizer
        + 'static,
{
    use inbharat_harness_core::{providers::HybridStage, ModelProvider};
    let v = &run.view;
    if !store::manual_byok_auto_scope(v) {
        return Err(super::fail("Structured round not authorized: run admission scope changed"));
    }
    if v.model != options.model {
        return Err(super::fail("Structured round not authorized: run admission model changed"));
    }
    if v.manual_output_token_limit != 0
        && (admitted_output == 0 || admitted_output > v.manual_output_token_limit)
    {
        return Err(super::fail("Structured round not authorized: run admission output limit changed"));
    }
    if !matches!(
        (v.mode, local.is_some()),
        (store::Mode::Cloud, false) | (store::Mode::Hybrid, true)
    ) {
        return Err(super::fail("Structured round not authorized: run admission mode/local executor mismatch"));
    }
    let target = v.provider.target();
    let model = v.model.clone();
    let context_tokens = crate::smartbridge_commands::listed_caps(
        &run.view.vault_id,
        run.epoch,
        run.view.revision,
        run.view.provider,
        &run.view.model,
    )
    .0;
    let rounds = Arc::new(NativeRounds {
        shared,
        run,
        trusted: host.clone(),
    });
    let cloud = Arc::new(
        wire::sb22_gateway::Stage::new(
            target,
            model.clone(),
            admitted_output,
            host.clone(),
            rounds,
        )?
        .with_context_tokens(context_tokens)
        .with_token_emitter(token_emitter),
    );
    let (provider, deferred): (Arc<dyn ModelProvider>, Option<Arc<HybridStage>>) = match local {
        None => (cloud, None),
        Some((adapter, local_model)) => {
            let stage = Arc::new(HybridStage::new(adapter, &local_model, cloud, &model)?);
            stage.defer_local_publication();
            (stage.clone(), Some(stage))
        }
    };
    let outcome = wire::sb22_gateway::run_bound(
        builder,
        provider,
        session,
        prompt,
        raw,
        options,
        cancel,
        host.as_ref(),
    )?;
    host.returned(&outcome).map_err(|_| super::fail(HELD))?;
    cancel.check("sb22.return")?;
    if let Some(stage) = deferred {
        stage.publish_deferred_local()?;
    }
    Ok(outcome)
}



#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use wire::sb22_gateway::Exchange;

    struct Deny;
    impl TrustedRun for Deny {
        fn approve_and_claim(
            &self,
            _: &Run,
            _: &wire::Prepared,
            _: &[(String, String)],
            _: &CancellationToken,
        ) -> Result<(u64, wire::Consent), ()> {
            Err(())
        }
        fn current(&self, _: &Run, _: u64) -> bool { false }
        fn enter_post(&self, _: &Run, _: u64, _: &str) -> Result<(), ()> { Err(()) }
        fn commit(&self, _: &Run, _: u64, _: &Decoded) -> Result<(), ()> { Err(()) }
    }

    #[test]
    fn uncertain_ollama_does_not_block_sarvam_or_openrouter_structured_round() {
        for (provider, target, model) in [
            (store::Provider::Sarvam, wire::Target::Sarvam, "sarvam-model"),
            (store::Provider::Openrouter, wire::Target::OpenRouter, "openrouter-model"),
        ] {
            let view = store::View {
                setup_snapshot: None,
                direct_limits: None,
                mode: store::Mode::Hybrid,
                permission: store::Permission::AskFirst,
                provider,
                model: model.into(),
                configured: true,
                authorized: false,
                limit_micro: 0,
                held_micro: 0,
                spent_micro: 0,
                dispatch_enabled: false,
                manual_unpriced_authorized: true,
                auto_handoff: true,
                tool_support: Some(true),
                manual_input_bytes_limit: 131072,
                manual_input_token_limit: 0,
                manual_output_token_limit: 0,
                continuous_byok: true,
                manual_requests_used: 0,
                manual_input_tokens_used: 0,
                manual_output_tokens_used: 0,
                manual_usage_unknown_requests: 0,
                manual_unsettled: 1,
                manual_uncertain_unacknowledged: 1,
                manual_unsettled_selected: 0,
                manual_uncertain_selected: 0,
                assist_extended: false,
                assist_workflows: false,
                additional: vec![],
                catalog: vec![],
                connected: vec![provider],
                native_setup: true,
                revision: 1,
                vault_id: "fixture".into(),
            };
            let run = Run {
                task: "conversation:fixture".into(),
                conversation: "fixture".into(),
                run: 1,
                epoch: 1,
                view,
            };
            let rounds = NativeRounds {
                shared: Arc::new(Mutex::new(None)),
                run,
                trusted: Arc::new(Deny),
            };
            let p = wire::Prepared::new(target, model, "weather", 64).unwrap();
            let error = match rounds.exchange(p, &[], &CancellationToken::new()) {
                Ok(_) => panic!("uncertain Ollama must not authorize this round"),
                Err(error) => error,
            };
            assert_eq!(
                error,
                "Structured round not authorized: approval claim failed"
            );
        }
    }
}
