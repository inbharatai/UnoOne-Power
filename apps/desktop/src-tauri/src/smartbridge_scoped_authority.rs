//! Native one-time review -> stage lineage -> exact first reservation.
//! A reservation is not transport entry. No route dispatches this lane yet.
use super::{store, wire, Preview, View};
use crate::active_task::cloud_task_authorization as lineage;
use inbharat_harness_core::{runtime::RootedHostReader, CancellationToken};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tauri::Manager;
use tokio::time::Instant;
use unoone_vault_core::Vault;
use wire::tool_wire::{
    Answer, First, LiveRound, Observation, ReadBinding, Round, RoundConsent, Scope, Second,
};

const DENIED: &str = "Cloud task approval missing, expired, or changed; no reservation";

struct ReviewSpec {
    scope: Scope,
    body: [u8; 32],
    lineage_scope: [u8; 32],
    deadline: Instant,
}

/// Does not implement Deserialize or expose an IPC constructor. The only
/// non-test mint is the existing main-window one-time review below.
pub(crate) struct NativeApproval {
    spec: ReviewSpec,
    binding: lineage::Binding,
    snapshot: View,
    task_key: String,
    attempt: String,
}

/// An unmatched reservation stays pending. Deliberately exposes no credential,
/// settlement, network method, or way to convert into a legacy text offer.
pub(crate) struct HeldFirstRound(
    #[allow(dead_code)] store::Binding,
    #[allow(dead_code)] crate::active_task::journal08::CloudFirstWorker,
);
impl HeldFirstRound {
    pub(crate) fn from_store(
        binding: store::Binding,
        worker: crate::active_task::journal08::CloudFirstWorker,
    ) -> Self {
        Self(binding, worker)
    }
}

fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

impl ReviewSpec {
    fn build(
        snapshot: &View,
        round: &Round<First>,
        reader: &RootedHostReader,
        path: &str,
        expected_file_digest: [u8; 32],
        deadline: Instant,
    ) -> store::R<(Self, String)> {
        let scope = round.scope();
        let p = round.prepared();
        let root = reader.root().to_str().ok_or(DENIED)?;
        if snapshot.mode != store::Mode::Cloud
            || !snapshot.manual_unpriced_authorized
            || snapshot.revision != scope.revision
            || snapshot.provider.target() != p.target()
            || snapshot.model != p.model()
            || expected_file_digest == [0; 32]
        {
            return Err(DENIED.into());
        }
        reader
            .validate_read_shape(reader.root(), path)
            .map_err(|_| DENIED)?;
        let body = hash(p.payload());
        let manifest = serde_json::json!({
            "contract": "rc407.cloud.read-match.v1", "mode": "cloud", "run": scope.run,
            "task": scope.task, "stage": scope.stage, "conversation": scope.conversation,
            "epoch": scope.epoch, "policy_revision": scope.revision, "policy_digest": scope.policy_digest,
            "owner":snapshot.vault_id, "provider":snapshot.provider.id(), "model":p.model(),
            "limit": p.limit(), "first_request_digest":body, "host_profile": RootedHostReader::PROFILE,
            "canonical_root":root, "relative_file":path, "expected_file_digest":expected_file_digest,
            "projection":"one boolean match and the provider's own call identifier; no path or file contents"
        });
        let manifest = serde_json::to_vec(&manifest).map_err(|_| DENIED)?;
        if root.chars().any(|c| c.is_control()) || path.chars().any(|c| c.is_control()) {
            return Err(DENIED.into());
        }
        let expected = expected_file_digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let preview = format!("Read one file on this device: {root} / {path}. Compare SHA-256 of the exact verified UTF-8 file bytes with this expected fingerprint: {expected}. The selected provider receives only whether those fingerprints match (yes/no) and its own call identifier. It does not receive the expected fingerprint, file path, or contents.");
        if preview.len() > 2048 {
            return Err(DENIED.into());
        }
        Ok((
            Self {
                scope: scope.clone(),
                body,
                lineage_scope: hash(&manifest),
                deadline,
            },
            preview,
        ))
    }

    #[cfg(test)]
    fn bind_after_review(self, shared: &store::Shared, snapshot: View) -> store::R<NativeApproval> {
        if self.deadline <= Instant::now() {
            return Err(DENIED.into());
        }
        let decision = lineage::NewDecision::from_explicit_host_decision(
            shared,
            &self.scope.conversation,
            self.lineage_scope,
        )?;
        let binding = lineage::bind(shared, lineage::Intent::New(&decision))?;
        Ok(self.approved(snapshot, binding))
    }

    fn approved(self, snapshot: View, binding: lineage::Binding) -> NativeApproval {
        let task_key = format!("typed-cloud:{}", binding.lineage());
        NativeApproval {
            spec: self,
            binding,
            snapshot,
            task_key,
            attempt: "observation:v1:round:1".into(),
        }
    }
}

/// Native owner-only caller, not a Tauri command. Reuses the existing review
/// panel once, disclosing both the exact first request and bounded local task.
/// This does not qualify a provider/model; the caller must already have done
/// so and hold the independent grant for the exact local action.
#[allow(dead_code)]
pub(crate) struct ReviewedFirstRound {
    round: Round<First>,
    approval: NativeApproval,
    pending: HeldFirstRound,
    reader: RootedHostReader,
    relative_path: String,
    expected_file_digest: [u8; 32],
}

pub(crate) fn review_and_reserve_chat_first(
    app: &tauri::AppHandle,
    round: Round<First>,
    reader: RootedHostReader,
    relative_path: &str,
    expected_file_digest: [u8; 32],
    cancel: &CancellationToken,
) -> store::R<ReviewedFirstRound> {
    let state = app.state::<crate::DesktopVaultState>();
    let active = || {
        !cancel.is_cancelled()
            && state.is_unlocked_mirror()
            && state.lock_epoch.load(Ordering::SeqCst) == round.scope().epoch
    };
    if !active() {
        return Err(DENIED.into());
    }
    let snapshot = store::settings(&state.vault, store::Request::View)?;
    let deadline = Instant::now() + Duration::from_secs(90);
    let (spec, local_observation) = ReviewSpec::build(
        &snapshot,
        &round,
        &reader,
        relative_path,
        expected_file_digest,
        deadline,
    )?;
    let preview = Preview {
        provider: snapshot.provider.id(),
        model: snapshot.model.clone(),
        payload: String::from_utf8(round.body().to_vec()).map_err(|_| DENIED)?,
        maximum: None,
        reported: Default::default(),
        cost_unknown: true,
        input_bytes_limit: Some(snapshot.manual_input_bytes_limit),
        input_token_limit: None,
        output_token_limit: Some(round.prepared().limit()),
        request_limit: None,
        requests_used: Some(snapshot.manual_requests_used),
        deadline,
    };
    // Do not hold the Vault or the writer transaction across owner input.
    if !crate::smartbridge_commands::ask_with_local_observation(
        app,
        &preview,
        Some(&local_observation),
        cancel,
    ) || !active()
    {
        return Err(DENIED.into());
    }
    let (approval, pending) = reserve_after_native_vote(
        &state.vault,
        spec,
        snapshot,
        &round,
        &state.lock_epoch,
        cancel,
    )?;
    Ok(ReviewedFirstRound {
        round,
        approval,
        pending,
        reader,
        relative_path: relative_path.to_owned(),
        expected_file_digest,
    })
}

fn reserve_after_native_vote(
    shared: &store::Shared,
    spec: ReviewSpec,
    snapshot: View,
    round: &Round<First>,
    epoch: &AtomicU64,
    cancel: &CancellationToken,
) -> store::R<(NativeApproval, HeldFirstRound)> {
    let decision = lineage::NewDecision::from_explicit_host_decision(
        shared,
        &spec.scope.conversation,
        spec.lineage_scope,
    )?;
    store::reserve_voted_cloud_first(
        shared,
        round,
        |v| {
            if cancel.is_cancelled()
                || Instant::now() >= spec.deadline
                || spec.scope.epoch != epoch.load(Ordering::SeqCst)
            {
                return Err(DENIED.into());
            }
            let binding = lineage::bind_in_transaction(v, lineage::Intent::New(&decision), true)?;
            Ok(spec.approved(snapshot, binding))
        },
        epoch,
        cancel,
    )
}

impl NativeApproval {
    pub(crate) fn retire_in_transaction(&self, vault: &mut Vault) -> store::R<()> {
        lineage::revoke_in_transaction(vault, &self.binding).map_err(Into::into)
    }

    // Called under G03's handle + OS transaction. No side effects or callbacks.
    pub(crate) fn check_in_transaction(
        &self,
        vault: &Vault,
        round: &Round<First>,
        epoch: &AtomicU64,
        cancel: &CancellationToken,
    ) -> store::R<(&View, &str, &str)> {
        let p = round.prepared();
        self.check_claim(
            vault,
            round.scope(),
            1,
            p.target(),
            p.model(),
            hash(p.payload()),
            epoch,
            cancel,
        )?;
        Ok((&self.snapshot, &self.task_key, &self.attempt))
    }
    #[allow(clippy::too_many_arguments)]
    fn check_claim(
        &self,
        vault: &Vault,
        scope: &Scope,
        number: u8,
        target: wire::Target,
        model: &str,
        digest: [u8; 32],
        epoch: &AtomicU64,
        cancel: &CancellationToken,
    ) -> store::R<()> {
        if number != 1
            || cancel.is_cancelled()
            || Instant::now() >= self.spec.deadline
            || epoch.load(Ordering::SeqCst) != self.spec.scope.epoch
            || scope != &self.spec.scope
            || target != self.snapshot.provider.target()
            || model != self.snapshot.model
            || digest != self.spec.body
        {
            return Err(DENIED.into());
        }
        lineage::check_binding_in_transaction(vault, &self.binding)?;
        Ok(())
    }
}

struct NativeRoundGate<'a> {
    approval: &'a NativeApproval,
    pending: &'a store::Binding,
    worker: &'a crate::active_task::journal08::CloudFirstWorker,
    epoch: &'a AtomicU64,
    cancel: &'a CancellationToken,
    expected: Option<[u8; 32]>,
}
impl NativeRoundGate<'_> {
    fn check(
        &self,
        vault: &Vault,
        scope: &Scope,
        number: u8,
        target: wire::Target,
        model: &str,
        digest: [u8; 32],
    ) -> store::R<()> {
        match self.expected {
            None => self.approval.check_claim(
                vault,
                scope,
                number,
                target,
                model,
                digest,
                self.epoch,
                self.cancel,
            ),
            Some(expected) if number == 2 && expected == digest => self.approval.check_claim(
                vault,
                scope,
                1,
                target,
                model,
                self.approval.spec.body,
                self.epoch,
                self.cancel,
            ),
            _ => Err(DENIED.into()),
        }
    }
}
impl LiveRound for NativeRoundGate<'_> {
    fn authorized(
        &self,
        scope: &Scope,
        number: u8,
        target: wire::Target,
        model: &str,
        digest: [u8; 32],
    ) -> bool {
        self.pending
            .scoped_first_live(
                self.worker,
                &scope.conversation,
                |v| self.check(v, scope, number, target, model, digest),
                || Ok(()),
            )
            .is_ok()
    }
    fn enter_post(
        &self,
        scope: &Scope,
        number: u8,
        target: wire::Target,
        model: &str,
        digest: [u8; 32],
        transition: &dyn Fn() -> Result<(), wire::Error>,
    ) -> Result<(), wire::Error> {
        self.pending
            .enter_scoped_post(
                self.worker,
                &scope.conversation,
                |v| self.check(v, scope, number, target, model, digest),
                || transition().map_err(|_| DENIED.into()),
            )
            .map_err(|_| wire::Error::Denied)
    }
}

/// A validated proposal is evidence of inference only, not permission to
/// dispatch a local tool, start a second round, or deliver a Chat response.
#[allow(dead_code)]
pub(crate) struct SettledFirstProposal {
    observation: Observation,
    approved: NativeApproval,
    _worker: HeldFirstRound,
    reader: RootedHostReader,
    relative_path: String,
    expected_file_digest: [u8; 32],
}

impl ReviewedFirstRound {
    /// Real transport entry for the sealed first round. No normal Chat caller
    /// yet: the product must qualify the exact provider and the whole stage.
    /// A pending receipt is pessimistically unresolved after any crash. It is
    /// not reused by a fresh runtime, even when there was no proven POST.
    pub(crate) async fn execute_first(
        self,
        epoch: &AtomicU64,
        cancel: &CancellationToken,
    ) -> store::R<SettledFirstProposal> {
        let Self {
            round,
            approval,
            pending,
            reader,
            relative_path,
            expected_file_digest,
        } = self;
        let scope = round.scope().clone();
        let target = round.target();
        let model = round.model().to_owned();
        let digest = hash(round.body());
        if !pending.0.matches(round.prepared()) {
            return Err(DENIED.into());
        }
        let c = RoundConsent::bind(
            &round,
            wire::Consent {
                target,
                authorized_body: round.body().to_vec(),
                deadline: approval.spec.deadline,
            },
        )
        .map_err(|_| DENIED)?;
        let entry = c.entry_control();
        let gate = NativeRoundGate {
            approval: &approval,
            pending: &pending.0,
            worker: &pending.1,
            expected: None,
            epoch,
            cancel,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let cancellation = async {
            while !cancel.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let _ = tx.send(());
        };
        let outcome = {
            let provider = wire::tool_wire::propose(round, c, &gate, &pending.0, rx);
            tokio::pin!(provider);
            tokio::select! { result = &mut provider => result, _ = cancellation => provider.await }
        };
        let observation = match outcome {
            Ok(o) => o,
            Err(error) => {
                // Keep a durable distinction between proved-unsent and
                // uncertain. The same private fence must prove prevention.
                if matches!(error, wire::tool_wire::AttemptError::BeforePost(_)) {
                    if let Some(proof) = entry.prevent_entry() {
                        if pending
                            .0
                            .settle_scoped_not_dispatched(&entry, proof)
                            .is_ok()
                        {
                            return Err("Cloud request did not enter POST; nothing was sent".into());
                        }
                    }
                    // Failure to persist that proof is not authorization to
                    // clear the reservation, including after a restart.
                    return Err("Cloud request not accepted; the pending receipt could not be safely retired".into());
                }
                let _ = pending.0.mark_manual_uncertain();
                return Err("Cloud round did not settle as accepted; reconcile the pending attempt before retrying".into());
            }
        };
        let (input, output) = (observation.usage.input, observation.usage.output);
        if pending
            .0
            .settle_scoped_first(
                &pending.1,
                &scope.conversation,
                |v| approval.check_claim(v, &scope, 1, target, &model, digest, epoch, cancel),
                input,
                output,
            )
            .is_err()
        {
            let _ = pending.0.mark_manual_uncertain();
            return Err(
                "Cloud result withheld because the exact round could not be settled".into(),
            );
        }
        Ok(SettledFirstProposal {
            observation,
            approved: approval,
            _worker: pending,
            reader,
            relative_path,
            expected_file_digest,
        })
    }
}

/// Process-local continuation. It can only be derived from a settled first
/// round and the sealed host-read receipt, not arbitrary text, bytes or IPC.
#[allow(dead_code)]
struct ReservedSecond {
    round: Round<Second>,
    digest: [u8; 32],
    approved: NativeApproval,
    worker: crate::active_task::journal08::CloudFirstWorker,
    pending: store::Binding,
}

impl SettledFirstProposal {
    /// Use the exact rooted Harness profile reviewed before provider round one.
    /// The journal worker and root/profile/path stay bound through round two.
    /// No vault/writer lock spans local file I/O or the external HTTP request.
    #[allow(dead_code)]
    fn observe_and_reserve(
        self,
        epoch: &AtomicU64,
        cancel: &CancellationToken,
    ) -> store::R<ReservedSecond> {
        let Self {
            observation,
            approved,
            _worker: HeldFirstRound(first, worker),
            reader,
            relative_path,
            expected_file_digest,
        } = self;
        let scope = &approved.spec.scope;
        let check = |vault: &Vault| {
            approved.check_claim(
                vault,
                scope,
                1,
                approved.snapshot.provider.target(),
                &approved.snapshot.model,
                approved.spec.body,
                epoch,
                cancel,
            )
        };
        first.authorize_scoped_observation(&worker, &scope.conversation, check)?;
        let receipt = reader
            .read(reader.root(), &relative_path, cancel)
            .map_err(|_| "Approved observation did not produce a verified Harness receipt")?;
        let binding = ReadBinding {
            scope,
            first_body_sha256: approved.spec.body,
            session_id: receipt.session_id().into(),
            provider_call_id: observation.call_id().into(),
            host_call_id: receipt.host_call_id().into(),
            verification_chain: receipt.verification_chain().into(),
            terminal_chain: receipt.turn_end_chain().into(),
            path: relative_path,
            expected_sha256: expected_file_digest,
        };
        let round = observation
            .continue_from(&binding, receipt)
            .map_err(|_| DENIED)?;
        let digest = hash(round.body());
        let pending = first.reserve_scoped_second(
            &worker,
            &scope.conversation,
            check,
            &approved.snapshot,
            &approved.task_key,
            round.prepared(),
        )?;
        Ok(ReservedSecond {
            round,
            digest,
            approved,
            worker,
            pending,
        })
    }

    /// Returns a settled Cloud answer to an authorized native caller. Not a
    /// Chat delivery receipt or a registration for an unqualified model.
    #[allow(dead_code)]
    pub(crate) async fn execute_second(
        self,
        epoch: &AtomicU64,
        cancel: &CancellationToken,
    ) -> store::R<Answer> {
        let ReservedSecond {
            round,
            digest,
            approved,
            worker,
            pending,
        } = self.observe_and_reserve(epoch, cancel)?;
        let scope = round.scope().clone();
        let target = round.target();
        let model = round.model().to_owned();
        if !pending.matches(round.prepared()) || hash(round.body()) != digest {
            return Err(DENIED.into());
        }
        let consent = RoundConsent::bind(
            &round,
            wire::Consent {
                target,
                authorized_body: round.body().to_vec(),
                deadline: approved.spec.deadline,
            },
        )
        .map_err(|_| DENIED)?;
        let entry = consent.entry_control();
        let gate = NativeRoundGate {
            approval: &approved,
            pending: &pending,
            worker: &worker,
            epoch,
            cancel,
            expected: Some(digest),
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        let cancellation = async {
            while !cancel.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let _ = tx.send(());
        };
        let result = {
            let provider = wire::tool_wire::finish(round, consent, &gate, &pending, rx);
            tokio::pin!(provider);
            tokio::select! { result = &mut provider => result, _ = cancellation => provider.await }
        };
        let answer = match result {
            Ok(o) => o,
            Err(error) => {
                if matches!(error, wire::tool_wire::AttemptError::BeforePost(_)) {
                    if let Some(proof) = entry.prevent_entry() {
                        if pending.settle_scoped_not_dispatched(&entry, proof).is_ok() {
                            return Err(
                                "Cloud continuation did not enter POST; nothing was sent".into()
                            );
                        }
                    }
                    return Err("Cloud continuation not accepted; its pending receipt could not be safely retired".into());
                }
                let _ = pending.mark_manual_uncertain();
                return Err(
                    "Cloud continuation did not settle as accepted; reconcile before retrying"
                        .into(),
                );
            }
        };
        if pending
            .settle_scoped_first(
                &worker,
                &scope.conversation,
                |v| gate.check(v, &scope, 2, target, &model, digest),
                answer.usage.input,
                answer.usage.output,
            )
            .is_err()
        {
            let _ =
                pending.mark_manual_uncertain_with_usage(answer.usage.input, answer.usage.output);
            return Err(
                "Cloud continuation answer withheld: exact settlement was not confirmed".into(),
            );
        }
        // A successful final result ends this exact lineage. If the closure
        // cannot be verified a new owner vote may still recover it safely;
        // do not present this terminal path as Chat delivery.
        pending.retire_scoped_lineage(|v| approved.retire_in_transaction(v))?;
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use wire::tool_wire::ObservationRequest;
    const PASS: &[u8] = b"G05 disposable test vault";

    struct Lab {
        _dir: tempfile::TempDir,
        vault_path: std::path::PathBuf,
        shared: store::Shared,
        reader: RootedHostReader,
        epoch: AtomicU64,
    }
    fn open(path: &std::path::Path) -> store::Shared {
        let mut v = Vault::open(path).unwrap();
        v.unlock(PASS).unwrap();
        Arc::new(Mutex::new(Some(v)))
    }
    impl Lab {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let vault_path = dir.path().join("vault");
            Vault::create(&vault_path, PASS).unwrap();
            let shared = open(&vault_path);
            let p = store::Provider::Openrouter;
            let model = "fixture";
            store::provision(
                &shared,
                &store::settings(&shared, store::Request::View).unwrap(),
                p,
                Some(model),
                &mut [b'X'; 32],
                || Ok(()),
            )
            .unwrap();
            store::settings(
                &shared,
                store::Request::UseInChat {
                    mode: store::Mode::Cloud,
                    provider: p,
                    model: model.into(),
                    listing_id: "offline".into(),
                    acknowledge_uncertain: false,
                    auto_handoff: false,
                    tool_support: None,
                },
            )
            .unwrap();
            let reader = RootedHostReader::new(dir.path()).unwrap();
            Self {
                _dir: dir,
                vault_path,
                shared,
                reader,
                epoch: AtomicU64::new(19),
            }
        }
        fn view(&self) -> View {
            store::settings(&self.shared, store::Request::View).unwrap()
        }
        fn round(&self, run: u64, limit: u32) -> Round<First> {
            Round::new(
                Scope {
                    conversation: "test-thread".into(),
                    task: "test-task".into(),
                    run,
                    stage: 4,
                    revision: self.view().revision,
                    epoch: 19,
                    policy_digest: [5; 32],
                },
                wire::Target::OpenRouter,
                "fixture",
                ObservationRequest::ReportMatch,
                limit,
            )
            .unwrap()
        }
        fn mint_after_fixture_review(&self, r: &Round<First>) -> NativeApproval {
            let view = self.view();
            let (s, preview) = ReviewSpec::build(
                &view,
                r,
                &self.reader,
                "proof.txt",
                [2; 32],
                Instant::now() + Duration::from_secs(60),
            )
            .unwrap();
            assert!(preview.contains("proof.txt"));
            assert!(!String::from_utf8_lossy(r.body()).contains("proof.txt"));
            s.bind_after_review(&self.shared, view).unwrap()
        }
        fn reserve(
            &self,
            shared: &store::Shared,
            approve: &NativeApproval,
            round: &Round<First>,
        ) -> store::R<HeldFirstRound> {
            store::reserve_reviewed_cloud_first(
                shared,
                approve,
                round,
                &self.epoch,
                &CancellationToken::new(),
            )
        }
    }
    #[test]
    fn exact_scoped_reservation_does_not_follow_changed_body_run_or_epoch_and_cannot_replay() {
        let lab = Lab::new();
        let r = lab.round(1, 64);
        let approval = lab.mint_after_fixture_review(&r);
        assert!(lab
            .reserve(&lab.shared, &approval, &lab.round(1, 63))
            .is_err());
        assert!(lab
            .reserve(&lab.shared, &approval, &lab.round(2, 64))
            .is_err());
        lab.epoch.store(20, Ordering::SeqCst);
        assert!(lab.reserve(&lab.shared, &approval, &r).is_err());
        lab.epoch.store(19, Ordering::SeqCst);
        let c = CancellationToken::new();
        c.cancel(inbharat_harness_core::CancelCause::User);
        assert!(
            store::reserve_reviewed_cloud_first(&lab.shared, &approval, &r, &lab.epoch, &c)
                .is_err()
        );
        assert_eq!(lab.view().manual_requests_used, 0);
        let held = lab.reserve(&lab.shared, &approval, &r).unwrap();
        assert_eq!(lab.view().manual_requests_used, 1);
        // Test-only settlement; the production held type exposes no exit or key.
        held.0.record_manual_usage(None, Some(2)).unwrap();
        drop(held);
        let reopened = open(&lab.vault_path);
        assert!(lab.reserve(&reopened, &approval, &r).is_err());
        assert_eq!(lab.view().manual_requests_used, 1);
    }
    #[test]
    fn exact_scoped_reservation_rechecks_revoked_lineage_from_distinct_vault_handle() {
        let lab = Lab::new();
        let r = lab.round(1, 64);
        let approval = lab.mint_after_fixture_review(&r);
        let reopened = open(&lab.vault_path);
        lineage::revoke(&reopened, &approval.binding).unwrap();
        assert!(lab.reserve(&lab.shared, &approval, &r).is_err());
        assert_eq!(lab.view().manual_requests_used, 0);
    }
    #[test]
    fn reviewed_read_shape_and_content_expectation_are_bound_to_lineage_not_sent() {
        let lab = Lab::new();
        let r = lab.round(1, 64);
        let view = lab.view();
        let deadline = Instant::now() + Duration::from_secs(60);
        let spec = |path, digest| ReviewSpec::build(&view, &r, &lab.reader, path, digest, deadline);
        let (a, _) = spec("first.txt", [1; 32]).unwrap();
        let (b, _) = spec("other.txt", [1; 32]).unwrap();
        let (c, _) = spec("first.txt", [2; 32]).unwrap();
        assert_ne!(a.lineage_scope, b.lineage_scope);
        assert_ne!(a.lineage_scope, c.lineage_scope);
        assert_eq!(a.body, b.body);
        assert_eq!(a.body, c.body);
        assert!(spec("../escape.txt", [1; 32]).is_err());
        assert!(
            ReviewSpec::build(&view, &r, &lab.reader, "first.txt", [1; 32], Instant::now())
                .unwrap()
                .0
                .bind_after_review(&lab.shared, lab.view())
                .is_err()
        );
    }
    #[test]
    fn exact_scoped_reservation_holds_pending_local_input_even_after_worker_drop_and_reopen() {
        use inbharat_harness_core::Value;
        let lab = Lab::new();
        let round = lab.round(1, 64);
        let approval = lab.mint_after_fixture_review(&round);
        let args = Value::parse_json(r#"{"action":"click"}"#).unwrap();
        let local_ticket = crate::active_task::journal08::Ticket::reserve(
            &lab.shared,
            "test-thread",
            "computer.act",
            &args,
            true,
            &[],
        )
        .unwrap()
        .unwrap();
        assert!(lab.reserve(&lab.shared, &approval, &round).is_err());
        assert_eq!(lab.view().manual_requests_used, 0);
        // No input is actually dispatched. Simulate loss of the original
        // worker while leaving its intent unconfirmed in the real ledger.
        drop(local_ticket);
        let reopened = open(&lab.vault_path);
        assert!(lab.reserve(&reopened, &approval, &round).is_err());
        assert_eq!(lab.view().manual_requests_used, 0);
    }

    #[test]
    fn exact_scoped_reservation_checks_legacy_unresolved_outcome_for_its_own_conversation() {
        use crate::outcome_ledger::{new_entry, record, OutcomeStatus};
        let lab = Lab::new();
        let round = lab.round(1, 64);
        let approval = lab.mint_after_fixture_review(&round);
        assert_eq!(
            record(
                &lab.shared,
                new_entry(
                    OutcomeStatus::Failed,
                    "fixture",
                    None,
                    None,
                    "test-thread",
                    false
                )
            ),
            1
        );
        assert!(lab.reserve(&lab.shared, &approval, &round).is_err());
        assert_eq!(lab.view().manual_requests_used, 0);
    }
    #[test]
    fn native_post_entry_observes_revocation_in_both_orderings_without_network() {
        use std::sync::atomic::AtomicUsize;
        for revoke_first in [true, false] {
            let lab = Lab::new();
            let round = lab.round(1, 64);
            let approval = lab.mint_after_fixture_review(&round);
            let pending = lab.reserve(&lab.shared, &approval, &round).unwrap();
            let reopened = open(&lab.vault_path);
            let cancel = CancellationToken::new();
            let gate = NativeRoundGate {
                approval: &approval,
                pending: &pending.0,
                worker: &pending.1,
                expected: None,
                epoch: &lab.epoch,
                cancel: &cancel,
            };
            let transitions = AtomicUsize::new(0);
            let input = || {
                gate.enter_post(
                    round.scope(),
                    1,
                    round.target(),
                    round.model(),
                    hash(round.body()),
                    &|| {
                        transitions.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    },
                )
            };
            if revoke_first {
                lineage::revoke(&reopened, &approval.binding).unwrap();
            }
            assert_eq!(input().is_ok(), !revoke_first);
            assert_eq!(
                transitions.load(Ordering::SeqCst),
                usize::from(!revoke_first)
            );
            if !revoke_first {
                lineage::revoke(&reopened, &approval.binding).unwrap();
                // Losing after entry is not a pre-entry cancellation; the
                // owner must reconcile its outcome and cannot retry it.
                assert!(!gate.authorized(
                    round.scope(),
                    1,
                    round.target(),
                    round.model(),
                    hash(round.body())
                ));
                assert!(pending
                    .0
                    .settle_scoped_first(
                        &pending.1,
                        &round.scope().conversation,
                        |v| approval.check_claim(
                            v,
                            round.scope(),
                            1,
                            round.target(),
                            round.model(),
                            hash(round.body()),
                            &lab.epoch,
                            &cancel
                        ),
                        Some(21),
                        Some(5)
                    )
                    .is_err());
            }
            pending.0.mark_manual_uncertain().unwrap();
            assert_eq!(lab.view().manual_uncertain_unacknowledged, 1);
            assert_eq!(lab.view().manual_output_tokens_used, 0);
        }
    }

    #[test]
    fn native_post_entry_rechecks_late_open_outcome_under_held_worker() {
        use crate::outcome_ledger::{new_entry, record, OutcomeStatus};
        let lab = Lab::new();
        let round = lab.round(1, 64);
        let approval = lab.mint_after_fixture_review(&round);
        let pending = lab.reserve(&lab.shared, &approval, &round).unwrap();
        let reopened = open(&lab.vault_path);
        assert_eq!(
            record(
                &reopened,
                new_entry(
                    OutcomeStatus::Failed,
                    "fixture",
                    None,
                    None,
                    "test-thread",
                    false
                )
            ),
            1
        );
        let cancel = CancellationToken::new();
        let gate = NativeRoundGate {
            approval: &approval,
            pending: &pending.0,
            worker: &pending.1,
            expected: None,
            epoch: &lab.epoch,
            cancel: &cancel,
        };
        assert!(gate
            .enter_post(
                round.scope(),
                1,
                round.target(),
                round.model(),
                hash(round.body()),
                &|| panic!("must not enter")
            )
            .is_err());
    }
    fn voted(
        lab: &Lab,
        owner: &store::Shared,
        reviewed: &Round<First>,
        sent: &Round<First>,
    ) -> store::R<(NativeApproval, HeldFirstRound)> {
        let view = lab.view();
        let (spec, _) = ReviewSpec::build(
            &view,
            reviewed,
            &lab.reader,
            "first.txt",
            [2; 32],
            Instant::now() + Duration::from_secs(90),
        )
        .unwrap();
        reserve_after_native_vote(
            owner,
            spec,
            view,
            sent,
            &lab.epoch,
            &CancellationToken::new(),
        )
    }

    #[test]
    fn failed_voted_reservation_retires_its_lineage_and_new_vote_can_reopen() {
        let lab = Lab::new();
        let r = lab.round(1, 64);
        assert!(voted(&lab, &lab.shared, &r, &lab.round(1, 63)).is_err());
        assert_eq!(lab.view().manual_requests_used, 0);
        let reopened = open(&lab.vault_path);
        // A generic (non-replacing) binding also succeeds, independently
        // proving the failed reservation actually retired its lineage.
        let orphan = lab.mint_after_fixture_review(&r);
        let (new, _held) = voted(&lab, &reopened, &r, &r).unwrap();
        let guard = reopened.lock().unwrap();
        let vault = guard.as_ref().unwrap();
        assert!(lineage::check_binding_in_transaction(vault, &orphan.binding).is_err());
        assert!(lineage::check_binding_in_transaction(vault, &new.binding).is_ok());
    }

    #[tokio::test]
    async fn runtime_cancellation_before_http_preserves_exact_unsent_receipt_and_allows_a_fresh_vote(
    ) {
        let lab = Lab::new();
        let round = lab.round(1, 64);
        let (approval, pending) = voted(&lab, &lab.shared, &round, &round).unwrap();
        let token = CancellationToken::new();
        token.cancel(inbharat_harness_core::CancelCause::User);
        let reviewed = ReviewedFirstRound {
            round,
            approval,
            pending,
            reader: RootedHostReader::new(lab.reader.root()).unwrap(),
            relative_path: "first.txt".into(),
            expected_file_digest: [2; 32],
        };
        match reviewed.execute_first(&lab.epoch, &token).await {
            Err(error) => assert!(error.contains("nothing was sent"), "{error}"),
            Ok(_) => panic!("cancelled before entry"),
        }
        assert_eq!(lab.view().manual_uncertain_unacknowledged, 0);
        assert_eq!(lab.view().manual_requests_used, 0);
        assert_eq!(lab.view().manual_usage_unknown_requests, 0);
        let r = lab.round(2, 64);
        assert!(voted(&lab, &open(&lab.vault_path), &r, &r).is_ok());
    }

    #[test]
    fn legacy_writer_serializes_after_entry_and_is_not_dropped() {
        use crate::outcome_ledger::{new_entry, record, OutcomeStatus};
        use std::{sync::mpsc, thread};
        let lab = Lab::new();
        let r = lab.round(1, 64);
        let (approval, pending) = voted(&lab, &lab.shared, &r, &r).unwrap();
        let token = CancellationToken::new();
        let gate = NativeRoundGate {
            approval: &approval,
            pending: &pending.0,
            worker: &pending.1,
            expected: None,
            epoch: &lab.epoch,
            cancel: &token,
        };
        let reopened = open(&lab.vault_path);
        let (start_tx, start_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let writer = thread::spawn(move || {
            start_rx.recv().unwrap();
            let count = record(
                &reopened,
                new_entry(
                    OutcomeStatus::Failed,
                    "fixture",
                    None,
                    None,
                    "test-thread",
                    false,
                ),
            );
            done_tx.send(count).unwrap();
        });
        let body = hash(r.body());
        gate.enter_post(r.scope(), 1, r.target(), r.model(), body, &|| {
            start_tx.send(()).unwrap();
            assert!(done_rx.recv_timeout(Duration::from_millis(120)).is_err());
            Ok(())
        })
        .unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 1);
        writer.join().unwrap();
        assert!(!gate.authorized(r.scope(), 1, r.target(), r.model(), body));
    }

    #[test]
    fn unresolved_provider_reservation_survives_reopen_and_blocks_replacement_vote() {
        let lab = Lab::new();
        let first = lab.round(1, 64);
        let (approval, held) = voted(&lab, &lab.shared, &first, &first).unwrap();
        let cancel = CancellationToken::new();
        let gate = NativeRoundGate {
            approval: &approval,
            pending: &held.0,
            worker: &held.1,
            epoch: &lab.epoch,
            cancel: &cancel,
            expected: None,
        };
        // Persist the entered marker without calling HTTP; this models loss
        // after the commit at the POST boundary, before a terminal receipt.
        gate.enter_post(
            first.scope(),
            1,
            first.target(),
            first.model(),
            hash(first.body()),
            &|| Ok(()),
        )
        .unwrap();
        drop(held);
        let next = lab.round(2, 64);
        assert!(voted(&lab, &open(&lab.vault_path), &next, &next).is_err());
        assert_eq!(lab.view().manual_requests_used, 1);
    }

    fn fixture_settled(lab: &Lab, path: &str, expected: &[u8]) -> SettledFirstProposal {
        let round = lab.round(1, 64);
        let (spec, _) = ReviewSpec::build(
            &lab.view(),
            &round,
            &lab.reader,
            path,
            hash(expected),
            Instant::now() + Duration::from_secs(90),
        )
        .unwrap();
        let approved = spec.bind_after_review(&lab.shared, lab.view()).unwrap();
        let pending = lab.reserve(&lab.shared, &approved, &round).unwrap();
        let outcome = serde_json::json!({"model":"fixture","choices":[{
            "index":0,"finish_reason":"tool_calls","message":{"role":"assistant",
            "content":null,"tool_calls":[{"id":"call_fixture","type":"function",
            "function":{"name":"observe_verified_flag","arguments":"{}"}}]}}],
            "usage":{"prompt_tokens":17,"completion_tokens":3}});
        let scope = round.scope().clone();
        let cancel = CancellationToken::new();
        let gate = NativeRoundGate {
            approval: &approved,
            pending: &pending.0,
            worker: &pending.1,
            epoch: &lab.epoch,
            cancel: &cancel,
            expected: None,
        };
        let digest = hash(round.body());
        gate.enter_post(&scope, 1, round.target(), round.model(), digest, &|| Ok(()))
            .unwrap();
        let obs = wire::tool_wire::decode_observation_fixture(
            round,
            &serde_json::to_vec(&outcome).unwrap(),
        )
        .unwrap();
        pending
            .0
            .settle_scoped_first(
                &pending.1,
                &scope.conversation,
                |v| gate.check(v, &scope, 1, wire::Target::OpenRouter, "fixture", digest),
                obs.usage.input,
                obs.usage.output,
            )
            .unwrap();
        SettledFirstProposal {
            observation: obs,
            approved,
            _worker: pending,
            reader: RootedHostReader::new(lab.reader.root()).unwrap(),
            relative_path: path.into(),
            expected_file_digest: hash(expected),
        }
    }

    #[test]
    fn native_second_uses_real_read_and_boolean_only_then_retains_nullable_usage() {
        for mismatch in [false, true] {
            let lab = Lab::new();
            std::fs::write(
                lab.reader.root().join("private-name.txt"),
                "private contents",
            )
            .unwrap();
            let expected: &[u8] = if mismatch {
                b"different"
            } else {
                b"private contents"
            };
            let token = CancellationToken::new();
            let ReservedSecond {
                round,
                digest,
                approved,
                worker,
                pending,
            } = fixture_settled(&lab, "private-name.txt", expected)
                .observe_and_reserve(&lab.epoch, &token)
                .unwrap();
            let json: serde_json::Value = serde_json::from_slice(round.body()).unwrap();
            assert_eq!(
                json["messages"][2]["content"],
                format!("{{\"matches\":{}}}", !mismatch)
            );
            assert_eq!(json["messages"][2]["tool_call_id"], "call_fixture");
            let bytes = String::from_utf8(round.body().to_vec()).unwrap();
            assert!(
                !bytes.contains("private contents")
                    && !bytes.contains("private-name")
                    && !bytes.contains("test-thread")
            );
            assert_eq!(lab.view().manual_requests_used, 2);
            let gate = NativeRoundGate {
                approval: &approved,
                pending: &pending,
                worker: &worker,
                epoch: &lab.epoch,
                cancel: &token,
                expected: Some(digest),
            };
            let enter = |d| {
                gate.enter_post(round.scope(), 2, round.target(), round.model(), d, &|| {
                    Ok(())
                })
            };
            assert!(enter([1; 32]).is_err());
            assert!(enter(digest).is_ok());
            pending
                .settle_scoped_first(
                    &worker,
                    &round.scope().conversation,
                    |v| gate.check(v, round.scope(), 2, round.target(), round.model(), digest),
                    None,
                    Some(5),
                )
                .unwrap();
            assert_eq!(lab.view().manual_output_tokens_used, 8);
        }
    }

    #[test]
    fn native_missing_read_or_revocation_cannot_reserve_round_two() {
        for revoke in [false, true] {
            let lab = Lab::new();
            let proposal = fixture_settled(&lab, "missing.txt", b"expected");
            if revoke {
                std::fs::write(lab.reader.root().join("missing.txt"), b"expected").unwrap();
                lineage::revoke(&open(&lab.vault_path), &proposal.approved.binding).unwrap();
            }
            assert!(proposal
                .observe_and_reserve(&lab.epoch, &CancellationToken::new())
                .is_err());
            assert_eq!(lab.view().manual_requests_used, 1);
        }
    }
    #[test]
    fn both_unentered_reservations_recover_after_drop_and_distinct_handle_reopen() {
        for second in [false, true] {
            let lab = Lab::new();
            let first = lab.round(1, 64);
            if second {
                std::fs::write(lab.reader.root().join("allowed.txt"), b"expected").unwrap();
                let pending = fixture_settled(&lab, "allowed.txt", b"expected")
                    .observe_and_reserve(&lab.epoch, &CancellationToken::new())
                    .unwrap();
                assert_eq!(lab.view().manual_requests_used, 2);
                // The same worker is still owned: a fresh vote cannot run
                // recovery merely because there is no live network request.
                assert!(voted(&lab, &open(&lab.vault_path), &first, &first).is_err());
                drop(pending);
            } else {
                let (_, pending) = voted(&lab, &lab.shared, &first, &first).unwrap();
                assert!(voted(&lab, &open(&lab.vault_path), &first, &first).is_err());
                drop(pending);
            }
            let reopened = open(&lab.vault_path);
            let next = lab.round(2, 64);
            let (_, pending) = voted(&lab, &reopened, &next, &next).unwrap();
            let usage = lab.view();
            assert_eq!(usage.manual_requests_used, if second { 2 } else { 1 });
            assert_eq!(usage.manual_uncertain_unacknowledged, 0);
            drop(pending);
        }
    }

    #[test]
    fn native_preview_exposes_exact_predicate_without_sending_it_to_provider() {
        let lab = Lab::new();
        let r = lab.round(1, 64);
        let (_, preview) = ReviewSpec::build(
            &lab.view(),
            &r,
            &lab.reader,
            "first.txt",
            [0x12; 32],
            Instant::now() + Duration::from_secs(60),
        )
        .unwrap();
        assert!(
            preview.contains(&"12".repeat(32))
                && preview.contains("verified UTF-8 file bytes")
                && preview.contains("yes/no")
        );
        assert!(!String::from_utf8_lossy(r.body()).contains(&"12".repeat(32)));
    }

    #[test]
    fn two_local_outcome_writers_under_transaction_contention_both_persist() {
        use crate::outcome_ledger::{has_open_entries, new_entry, record, OutcomeStatus};
        use std::{sync::mpsc, thread};
        let lab = Lab::new();
        let guard = lab.shared.lock().unwrap();
        let tx = crate::active_task::journal08::transaction(guard.as_ref().unwrap()).unwrap();
        let (ready_s, ready_r) = mpsc::channel();
        let (done_s, done_r) = mpsc::channel();
        let kids: Vec<_> = ["local-a", "local-b"]
            .into_iter()
            .map(|conversation| {
                let h = open(&lab.vault_path);
                let ready = ready_s.clone();
                let done = done_s.clone();
                thread::spawn(move || {
                    ready.send(()).unwrap();
                    done.send(record(
                        &h,
                        new_entry(
                            OutcomeStatus::Failed,
                            "fixture",
                            None,
                            None,
                            conversation,
                            false,
                        ),
                    ))
                    .unwrap();
                })
            })
            .collect();
        for _ in 0..2 {
            ready_r.recv().unwrap();
        }
        assert!(done_r.recv_timeout(Duration::from_millis(120)).is_err());
        drop(tx);
        drop(guard);
        for k in kids {
            k.join().unwrap();
        }
        let mut persisted_counts =
            [(); 2].map(|_| done_r.recv_timeout(Duration::from_secs(3)).unwrap());
        persisted_counts.sort_unstable();
        assert_eq!(persisted_counts, [1, 2]);
        let h = open(&lab.vault_path);
        assert!(has_open_entries(&h, "local-a") && has_open_entries(&h, "local-b"));
    }
    #[test]
    fn opted_in_local_effect_window_blocks_cloud_before_legacy_record_exists() {
        use crate::active_task::journal08::begin_local_effect_window;
        use crate::outcome_ledger::{has_open_entries, new_entry, record, OutcomeStatus};
        let lab = Lab::new();
        let r = lab.round(1, 64);
        let local = open(&lab.vault_path);
        let owned = begin_local_effect_window(&local, "test-thread").unwrap();
        // An opted-in local action would run here, before its record exists.
        assert!(!has_open_entries(&local, "test-thread"));
        assert!(voted(&lab, &lab.shared, &r, &r).is_err());
        assert_eq!(
            record(
                &local,
                new_entry(
                    OutcomeStatus::Failed,
                    "fixture",
                    None,
                    None,
                    "test-thread",
                    false
                )
            ),
            1
        );
        drop(owned);
        assert!(voted(&lab, &lab.shared, &r, &r).is_err());
        assert_eq!(lab.view().manual_requests_used, 0);
    }
}
