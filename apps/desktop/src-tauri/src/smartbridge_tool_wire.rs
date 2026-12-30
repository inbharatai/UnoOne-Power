//! One native boolean observation, two bounded unary OpenAI rounds. This is
//! transport, not consent, capability qualification, or a tool dispatcher.
use super::{model_id, send_decoded_ref, Consent, Error, Prepared, Target, VaultBinding};
use inbharat_harness_core::runtime::VerifiedHostRead;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    Arc,
};
use tokio::sync::oneshot;

const ALIAS: &str = "observe_verified_flag";
const BODY: usize = 16 * 1024;
const MAX_OUTPUT: u32 = 2048; // Lane budget, not a provider capability claim.
const ANSWER: usize = 8192;

/// Host-owned identity. Never serialized to the provider or accepted via IPC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(crate) conversation: String,
    pub(crate) task: String,
    pub(crate) run: u64,
    pub(crate) stage: u64,
    pub(crate) revision: u64,
    pub(crate) epoch: u64,
    pub(crate) policy_digest: [u8; 32],
}
impl Scope {
    fn valid(&self) -> bool {
        fn id(s: &str) -> bool {
            !s.is_empty() && s.len() <= 256 && s.bytes().all(|b| b.is_ascii_graphic())
        }
        id(&self.conversation)
            && id(&self.task)
            && self.run != 0
            && self.stage != 0
            && self.policy_digest != [0; 32]
    }
}

/// The only task-to-provider projection currently supported by this lane.
/// It contains no caller text or local evidence. Selecting it is NOT approval:
/// the native Gateway must separately authorize this exact disclosure and the
/// resulting bytes under durable task/round authority before dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObservationRequest {
    ReportMatch,
}
impl ObservationRequest {
    fn public_text(self) -> &'static str {
        match self {
            Self::ReportMatch => {
                "Request the boolean observation, then briefly report whether it matched."
            }
        }
    }
}

pub(crate) struct Round<S> {
    scope: Scope,
    public_request: ObservationRequest,
    wire: Box<Prepared>,
    identity: Arc<()>,
    _phase: std::marker::PhantomData<S>,
}
pub(crate) enum First {}
pub(crate) enum Second {}
impl<S> Round<S> {
    pub(crate) fn prepared(&self) -> &Prepared {
        &self.wire
    }
    pub(crate) fn scope(&self) -> &Scope {
        &self.scope
    }
    pub(crate) fn target(&self) -> Target {
        self.wire.target
    }
    pub(crate) fn model(&self) -> &str {
        &self.wire.model
    }
    pub(crate) fn body(&self) -> &[u8] {
        &self.wire.body
    }
}
impl Round<First> {
    /// The caller must prove the exact provider/model has native tool support
    /// and authorize these bytes; a provider list entry is not that proof.
    pub(crate) fn new(
        scope: Scope,
        target: Target,
        model: &str,
        public_request: ObservationRequest,
        output_limit: u32,
    ) -> Result<Self, Error> {
        if !scope.valid()
            || target != Target::OpenRouter
            || !model_id(model)
            || model.contains('/')
            || model.contains(':')
            || !(1..=MAX_OUTPUT).contains(&output_limit)
        {
            return Err(Error::InvalidInput);
        }
        let wire = wire(
            model,
            output_limit,
            json!({
                "model": model, "stream": false, "store":false, "max_completion_tokens": output_limit,
                "messages": [{"role":"user", "content":public_request.public_text()}],
                "tools": [{"type":"function","function":{
                    "name":ALIAS,"description":"Request the one approved boolean observation.",
                    "strict":true,"parameters":{"type":"object","properties":{},"required":[],"additionalProperties":false}
                }}],
                "tool_choice":{"type":"function","function":{"name":ALIAS}},"parallel_tool_calls":false
            }),
        )?;
        Ok(Self {
            scope,
            public_request,
            wire: Box::new(wire),
            identity: Arc::new(()),
            _phase: std::marker::PhantomData,
        })
    }
}

/// Local-only binding supplied by the exact authorized host read lane, never
/// by the provider. The Gateway must check the grant and durable attempt first.
/// A Session projection is evidence, not standalone egress authority.
pub(crate) struct ReadBinding<'a> {
    pub(crate) scope: &'a Scope,
    pub(crate) first_body_sha256: [u8; 32],
    pub(crate) session_id: String,
    pub(crate) provider_call_id: String,
    pub(crate) host_call_id: String,
    pub(crate) verification_chain: String,
    pub(crate) terminal_chain: String,
    pub(crate) path: String,
    pub(crate) expected_sha256: [u8; 32],
}

pub(crate) struct Observation {
    scope: Scope,
    public_request: ObservationRequest,
    model: String,
    limit: u32,
    id: String,
    first_body_sha256: [u8; 32],
    pub(crate) usage: Usage,
}
impl Observation {
    pub(crate) fn call_id(&self) -> &str {
        &self.id
    }
    /// Accept only a sealed receipt minted at actual Harness dispatch, not a
    /// transcript, model reply, synthetic recovery, or manually assembled Session.
    /// Gateway must still match the durable receipt and reauthorize disclosure.
    pub(crate) fn continue_from(
        self,
        binding: &ReadBinding<'_>,
        receipt: VerifiedHostRead,
    ) -> Result<Round<Second>, Error> {
        if &self.scope != binding.scope
            || self.id != binding.provider_call_id
            || self.first_body_sha256 != binding.first_body_sha256
            || receipt.session_id() != binding.session_id
            || receipt.host_call_id() != binding.host_call_id
            || receipt.verification_chain() != binding.verification_chain
            || receipt.turn_end_chain() != binding.terminal_chain
            || receipt.path() != binding.path
        {
            return Err(Error::Denied);
        }
        let verified = <[u8; 32]>::from(Sha256::digest(receipt.output().as_bytes()))
            == binding.expected_sha256;
        let wire = wire(
            &self.model,
            self.limit,
            json!({
                "model":self.model,"stream":false,"store":false,"max_completion_tokens":self.limit,
                "messages":[{"role":"user","content":self.public_request.public_text()},
                    {"role":"assistant","content":null,"tool_calls":[{"id":self.id,"type":"function","function":{"name":ALIAS,"arguments":"{}"}}]},
                    {"role":"tool","tool_call_id":self.id,"content":if verified {"{\"matches\":true}"} else {"{\"matches\":false}"}}]
            }),
        )?;
        Ok(Round {
            scope: self.scope,
            public_request: self.public_request,
            wire: Box::new(wire),
            identity: Arc::new(()),
            _phase: std::marker::PhantomData,
        })
    }
}

fn wire(model: &str, limit: u32, value: Value) -> Result<Prepared, Error> {
    let body = serde_json::to_vec(&value).map_err(|_| Error::InvalidInput)?;
    if body.len() > BODY {
        return Err(Error::TooLarge);
    }
    let input_bytes = body.len();
    Ok(Prepared {
        target: Target::OpenRouter,
        model: model.into(),
        body,
        input_bytes,
        limit,
    })
}

#[derive(Debug, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct Usage {
    #[serde(rename = "prompt_tokens")]
    pub(crate) input: Option<u64>,
    #[serde(rename = "completion_tokens")]
    pub(crate) output: Option<u64>,
}
pub(crate) struct Answer {
    pub(crate) text: String,
    pub(crate) usage: Usage,
}
#[derive(Deserialize)]
struct Envelope {
    model: String,
    choices: [Choice; 1],
    usage: Option<Usage>,
    error: Option<Value>,
}
#[derive(Deserialize)]
struct Choice {
    index: u32,
    finish_reason: String,
    message: Message,
    error: Option<Value>,
}
#[derive(Deserialize)]
struct Message {
    role: String,
    content: Option<String>,
    tool_calls: Option<[Call; 1]>,
    refusal: Option<Value>,
    function_call: Option<Value>,
    audio: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    function: Function,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Function {
    name: String,
    arguments: String,
}

fn envelope(req: &Prepared, data: &[u8]) -> Result<(Choice, Usage), Error> {
    let env: Envelope =
        serde_json::from_slice(data).map_err(|_| Error::ProtocolStage("tool_response_schema"))?;
    if env.model != req.model {
        return Err(Error::ProtocolStage("response_model"));
    }
    let [choice] = env.choices;
    if env.error.is_some()
        || choice.error.is_some()
        || choice.index != 0
        || choice.message.role != "assistant"
        || choice.message.refusal.is_some()
        || choice.message.function_call.is_some()
        || choice.message.audio.is_some()
    {
        return Err(Error::ProtocolStage("tool_response_schema"));
    }
    let usage = env.usage.unwrap_or_default();
    if usage.output.is_some_and(|n| n > u64::from(req.limit)) {
        return Err(Error::ProtocolStage("tool_response_usage"));
    }
    Ok((choice, usage))
}

fn proposal(req: &Prepared, data: &[u8]) -> Result<(String, Usage), Error> {
    let (choice, usage) = envelope(req, data)?;
    let Some([call]) = choice.message.tool_calls else {
        return Err(Error::ProtocolStage("tool_proposal"));
    };
    if choice.finish_reason != "tool_calls"
        || choice
            .message
            .content
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        || call.kind != "function"
        || call.function.name != ALIAS
        || call.function.arguments.trim() != "{}"
        || !(1..=80).contains(&call.id.len())
        || !call
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(Error::ProtocolStage("tool_proposal"));
    }
    Ok((call.id, usage))
}
fn answer(req: &Prepared, data: &[u8]) -> Result<Answer, Error> {
    let (choice, usage) = envelope(req, data)?;
    let Some(text) = choice.message.content else {
        return Err(Error::ProtocolStage("tool_answer"));
    };
    if choice.finish_reason != "stop"
        || choice.message.tool_calls.is_some()
        || text.trim().is_empty()
        || text.len() > ANSWER
        || text.contains('\0')
    {
        return Err(Error::ProtocolStage("tool_answer"));
    }
    Ok(Answer { text, usage })
}

// Only the process-local entry arbitration, not a durable journal disposition.
const READY: u8 = 0;
const ENTERED: u8 = 1;
const PREVENTED: u8 = 2;

#[derive(Default)]
struct DispatchFence(AtomicU8);
impl DispatchFence {
    fn enter(&self) -> Result<(), Error> {
        self.0
            .compare_exchange(READY, ENTERED, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| ())
            .map_err(|_| Error::Denied)
    }
    fn entered(&self) -> bool {
        self.0.load(Ordering::Acquire) == ENTERED
    }
    fn may_prepare(&self) -> bool {
        self.0.load(Ordering::Acquire) == READY
    }
}

/// The coordinator must retain this exact in-process identity along with the
/// durable claim. Another permit with identical bytes cannot supply its proof.
pub(crate) struct RoundEntryControl(Arc<DispatchFence>);
/// Non-serializable, one-shot proof; produced only by winning before POST.
pub(crate) struct NeverEntered<'a>(&'a DispatchFence);
impl RoundEntryControl {
    pub(crate) fn prevent_entry(&self) -> Option<NeverEntered<'_>> {
        self.0
             .0
            .compare_exchange(READY, PREVENTED, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| NeverEntered(self.0.as_ref()))
    }
    pub(crate) fn accepts(&self, proof: NeverEntered<'_>) -> bool {
        std::ptr::eq(self.0.as_ref(), proof.0)
    }
}

/// Mint only after the native Gateway has reserved this exact round under the
/// current task authority. Scope binding is checked even for identical bodies.
/// This is not a journal claim or evidence the model has been qualified.
pub(crate) struct RoundConsent<S> {
    scope: Scope,
    selected_model: String,
    wire: Consent,
    fence: Arc<DispatchFence>,
    identity: Arc<()>,
    _phase: std::marker::PhantomData<S>,
}
impl<S> RoundConsent<S> {
    pub(crate) fn bind(round: &Round<S>, wire: Consent) -> Result<Self, Error> {
        wire.check(&round.wire)?;
        Ok(Self {
            scope: round.scope.clone(),
            selected_model: round.wire.model.clone(),
            wire,
            fence: Arc::new(DispatchFence::default()),
            identity: round.identity.clone(),
            _phase: std::marker::PhantomData,
        })
    }
    pub(crate) fn entry_control(&self) -> RoundEntryControl {
        RoundEntryControl(self.fence.clone())
    }
    fn into_wire(self, round: &Round<S>) -> Result<Consent, Error> {
        if !Arc::ptr_eq(&self.identity, &round.identity)
            || self.scope != round.scope
            || self.selected_model != round.wire.model
        {
            return Err(Error::Denied);
        }
        self.wire.check(&round.wire)?;
        Ok(self.wire)
    }
}

/// Must be implemented by the real, policy-owning Gateway. Checks that this
/// exact round and disclosure are still authorized. The wire is unregistered.
/// No lock held by Vault or the attempt journal may be re-entered by this port.
pub(crate) trait LiveRound: Sync {
    fn authorized(
        &self,
        scope: &Scope,
        round: u8,
        target: Target,
        model: &str,
        body_sha256: [u8; 32],
    ) -> bool;
    /// A native authority can linearize the in-process entry transition
    /// inside its policy/effect transaction. The callback does no network I/O.
    fn enter_post(&self, scope: &Scope, round: u8, target: Target, model: &str,
        digest: [u8; 32], transition: &dyn Fn() -> Result<(), Error>) -> Result<(), Error> {
        if !self.authorized(scope, round, target, model, digest) { return Err(Error::Denied); }
        transition()
    }

}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AttemptError {
    /// The transport had not entered its POST boundary (not a durable release proof).
    BeforePost(Error),
    /// Once the POST boundary is crossed, error/cancel/revocation means usage
    /// is unknown. Never substitute zero or parse usage from rejected bodies.
    OutcomeUnknown(Error),
}

struct LiveCheck<'a> {
    scope: &'a Scope,
    round: u8,
    target: Target,
    model: &'a str,
    digest: [u8; 32],
    gate: &'a dyn LiveRound,
    fence: Arc<DispatchFence>,
}
impl LiveCheck<'_> {
    fn recheck(&self) -> Result<(), Error> {
        if self
            .gate
            .authorized(self.scope, self.round, self.target, self.model, self.digest)
        {
            Ok(())
        } else {
            Err(Error::Denied)
        }
    }
    fn enter(&self) -> Result<(), Error> {
        self.gate.enter_post(self.scope, self.round, self.target, self.model, self.digest,
            &|| self.fence.enter())
    }
    fn result<T>(&self, received: Result<T, Error>) -> Result<T, AttemptError> {
        received
            .and_then(|value| {
                self.recheck()?;
                Ok(value)
            })
            .map_err(|e| {
                if self.fence.entered() {
                    AttemptError::OutcomeUnknown(e)
                } else {
                    AttemptError::BeforePost(e)
                }
            })
    }
}

async fn exchange<S, T>(
    mut round: Round<S>,
    number: u8,
    consent: RoundConsent<S>,
    gate: &dyn LiveRound,
    vault: &dyn VaultBinding,
    stop: oneshot::Receiver<()>,
    decode: impl FnOnce(&Prepared, &[u8]) -> Result<T, Error>,
) -> Result<T, AttemptError> {
    let fence = consent.fence.clone();
    if !fence.may_prepare() {
        return Err(AttemptError::BeforePost(Error::Denied));
    }
    let consent = consent
        .into_wire(&round)
        .map_err(AttemptError::BeforePost)?;
    let model = round.wire.model.clone();
    let check = LiveCheck {
        scope: &round.scope,
        round: number,
        target: round.wire.target,
        model: &model,
        digest: Sha256::digest(&round.wire.body).into(),
        gate,
        fence,
    };
    check.recheck().map_err(AttemptError::BeforePost)?;
    let received = send_decoded_ref(
        &mut round.wire,
        consent,
        None,
        Some(vault),
        stop,
        || check.enter(),
        decode,
    )
    .await;
    check.result(received)
}

#[cfg(test)]
pub(crate) fn decode_observation_fixture(round: Round<First>, body: &[u8]) -> Result<Observation, Error> {
    let (id, usage) = proposal(&round.wire, body)?;
    Ok(Observation { first_body_sha256: Sha256::digest(&round.wire.body).into(),
        scope: round.scope, public_request: round.public_request, model:round.wire.model,
        limit:round.wire.limit,id,usage })
}

pub(crate) async fn propose(
    round: Round<First>,
    consent: RoundConsent<First>,
    gate: &dyn LiveRound,
    vault: &dyn VaultBinding,
    stop: oneshot::Receiver<()>,
) -> Result<Observation, AttemptError> {
    let model = round.wire.model.clone();
    let limit = round.wire.limit;
    let digest = Sha256::digest(&round.wire.body).into();
    let scope = round.scope.clone();
    let public_request = round.public_request;
    let (id, usage) = exchange(round, 1, consent, gate, vault, stop, proposal).await?;
    Ok(Observation {
        scope,
        public_request,
        model,
        limit,
        id,
        first_body_sha256: digest,
        usage,
    })
}
pub(crate) async fn finish(
    round: Round<Second>,
    consent: RoundConsent<Second>,
    gate: &dyn LiveRound,
    vault: &dyn VaultBinding,
    stop: oneshot::Receiver<()>,
) -> Result<Answer, AttemptError> {
    exchange(round, 2, consent, gate, vault, stop, answer).await
}

#[path = "smartbridge_observation_model.rs"]
pub(crate) mod observation_model;

#[cfg(test)]
mod tests {
    use super::*;
    const MODEL: &str = "fixture-model-2026-12-01";
    fn scope() -> Scope {
        Scope {
            conversation: "private-thread".into(),
            task: "private-task".into(),
            run: 1,
            stage: 2,
            revision: 3,
            epoch: 4,
            policy_digest: [5; 32],
        }
    }
    fn first() -> Round<First> {
        Round::new(
            scope(),
            Target::OpenRouter,
            MODEL,
            ObservationRequest::ReportMatch,
            100,
        )
        .unwrap()
    }
    fn proposed() -> Vec<u8> {
        serde_json::to_vec(
            &json!({"model":MODEL,"choices":[{"index":0,"finish_reason":"tool_calls",
          "message":{"role":"assistant","content":null,"tool_calls":[{
            "id":"call_7","type":"function","function":{"name":ALIAS,"arguments":"{}"}}]}}],
            "usage":{"prompt_tokens":40,"completion_tokens":8}}),
        )
        .unwrap()
    }
    fn issued(r: Round<First>) -> Observation {
        let (id, usage) = proposal(&r.wire, &proposed()).unwrap();
        observation(r, id, usage)
    }
    fn observation(r: Round<First>, id: String, usage: Usage) -> Observation {
        let first_body_sha256 = Sha256::digest(&r.wire.body).into();
        Observation {
            scope: r.scope,
            public_request: r.public_request,
            model: r.wire.model,
            limit: r.wire.limit,
            id,
            first_body_sha256,
            usage,
        }
    }
    #[test]
    fn exact_entry_proof_cannot_be_substituted_even_for_identical_bodies() {
        let r = first();
        let a = consent(&r);
        let b = consent(&r);
        let a_control = a.entry_control();
        let b_control = b.entry_control();
        let proof = a_control.prevent_entry().expect("beats POST entry");
        assert!(!b_control.accepts(proof));
        assert_eq!(a.fence.enter(), Err(Error::Denied));
        assert!(a_control.prevent_entry().is_none(), "only one proof");
        assert!(b.fence.enter().is_ok());
        assert!(
            b_control.prevent_entry().is_none(),
            "after entry the outcome is unknown"
        );
    }

    #[tokio::test]
    async fn already_prevented_exact_attempt_never_touches_vault_or_post() {
        struct NoVault;
        impl VaultBinding for NoVault {
            fn credential(&self, _: Target) -> Result<reqwest::header::HeaderValue, Error> {
                panic!("prevented attempt must not request a credential")
            }
        }
        let r = first();
        let permit = consent(&r);
        let control = permit.entry_control();
        let proof = control.prevent_entry().unwrap();
        let (_send, stop) = oneshot::channel();
        assert!(control.accepts(proof));
        assert_eq!(
            propose(r, permit, &Allow, &NoVault, stop).await.err(),
            Some(AttemptError::BeforePost(Error::Denied))
        );
    }

    #[test]
    fn prevent_and_post_entry_race_has_exactly_one_winner() {
        use std::sync::Barrier;
        for _ in 0..32 {
            let r = first();
            let permit = consent(&r);
            let control = permit.entry_control();
            let ready = Barrier::new(2);
            std::thread::scope(|threads| {
                let post = threads.spawn(|| {
                    ready.wait();
                    permit.fence.enter().is_ok()
                });
                ready.wait();
                let prevented = control.prevent_entry().is_some_and(|p| control.accepts(p));
                assert_ne!(post.join().unwrap(), prevented);
            });
        }
    }

    #[test]
    fn only_admitted_wire_family_and_exact_identity() {
        assert!(Round::new(
            scope(),
            Target::OpenRouter,
            MODEL,
            ObservationRequest::ReportMatch,
            10
        )
        .is_ok());
        for target in [Target::OllamaCloud, Target::OllamaLocal, Target::Sarvam] {
            assert!(
                Round::new(scope(), target, MODEL, ObservationRequest::ReportMatch, 10).is_err()
            );
        }
        assert!(Round::new(
            scope(),
            Target::OpenRouter,
            "proxy/model",
            ObservationRequest::ReportMatch,
            10
        )
        .is_err());
        let x = first();
        let data = String::from_utf8(proposed())
            .unwrap()
            .replace(MODEL, "different-model");
        assert_eq!(
            proposal(&x.wire, data.as_bytes()).err(),
            Some(Error::ProtocolStage("response_model"))
        );
        assert_eq!(
            proposal(&x.wire, &proposed()).unwrap().1,
            Usage {
                input: Some(40),
                output: Some(8)
            }
        );
    }
    #[test]
    fn choice_error_rejects_otherwise_valid_proposal_and_answer() {
        let req = first();
        for (body, accept) in [(proposed(), true), (finish_data(), false)] {
            let mut body: Value = serde_json::from_slice(&body).unwrap();
            body["choices"][0]["error"] =
                serde_json::json!({"code": 502, "message": "not a result"});
            let failure = if accept {
                proposal(&req.wire, &serde_json::to_vec(&body).unwrap()).err()
            } else {
                answer(&req.wire, &serde_json::to_vec(&body).unwrap()).err()
            };
            assert_eq!(failure, Some(Error::ProtocolStage("tool_response_schema")));
            body["choices"][0]["error"] = Value::Null;
            assert!(if accept {
                proposal(&req.wire, &serde_json::to_vec(&body).unwrap()).is_ok()
            } else {
                answer(&req.wire, &serde_json::to_vec(&body).unwrap()).is_ok()
            });
        }
    }

    #[test]
    fn malformed_mixed_truncated_and_unoffered_calls_fail_closed() {
        let r = first();
        let good = String::from_utf8(proposed()).unwrap();
        for bad in [
            good.replace(ALIAS, "shell"),
            good.replace("\"{}\"", "\"{\\\"command\\\":1}\""),
            good.replace(
                "\"finish_reason\":\"tool_calls\"",
                "\"finish_reason\":\"length\"",
            ),
            good.replace("\"content\":null", "\"content\":\"act now\""),
            good.replace("\"index\":0", "\"index\":0,\"index\":0"),
            good.replace("\"completion_tokens\":8", "\"completion_tokens\":101"),
            good[..good.len() - 1].into(),
        ] {
            assert!(
                proposal(&r.wire, bad.as_bytes()).is_err(),
                "invalid shape should not produce a tool call"
            );
        }
    }
    struct Allow;
    impl LiveRound for Allow {
        fn authorized(&self, _: &Scope, _: u8, _: Target, _: &str, _: [u8; 32]) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn old_scope_is_denied_before_any_credential_or_network_access() {
        struct NoVault;
        impl VaultBinding for NoVault {
            fn credential(&self, _: Target) -> Result<reqwest::header::HeaderValue, Error> {
                panic!("cross-scope round attempted credential access")
            }
        }
        let original = first();
        let consent = RoundConsent::bind(
            &original,
            Consent {
                target: original.target(),
                authorized_body: original.body().to_vec(),
                deadline: super::super::Instant::now() + std::time::Duration::from_secs(4),
            },
        )
        .unwrap();
        let mut stale = first();
        stale.scope.task = "replacement-task".into();
        assert_eq!(stale.body(), original.body());
        let (_sender, stop) = oneshot::channel();
        assert_eq!(
            propose(stale, consent, &Allow, &NoVault, stop).await.err(),
            Some(AttemptError::BeforePost(Error::Denied))
        );
    }

    const PATH: &str = "private-receipt.txt";
    const LOCAL_DATA: &str = "do not put these private bytes on the wire";
    fn binding<'a>(
        o: &Observation,
        scope: &'a Scope,
        receipt: &VerifiedHostRead,
        expected: &str,
    ) -> ReadBinding<'a> {
        ReadBinding {
            scope,
            first_body_sha256: o.first_body_sha256,
            session_id: receipt.session_id().into(),
            provider_call_id: "call_7".into(),
            host_call_id: receipt.host_call_id().into(),
            verification_chain: receipt.verification_chain().into(),
            terminal_chain: receipt.turn_end_chain().into(),
            path: PATH.into(),
            expected_sha256: Sha256::digest(expected.as_bytes()).into(),
        }
    }
    fn finish_data() -> Vec<u8> {
        serde_json::to_vec(&json!({"model":MODEL,"choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"The result matched."}}],"usage":{"completion_tokens":3}})).unwrap()
    }
    fn consent<S>(r: &Round<S>) -> RoundConsent<S> {
        RoundConsent::bind(
            r,
            Consent {
                target: r.target(),
                authorized_body: r.body().to_vec(),
                deadline: super::super::Instant::now() + std::time::Duration::from_secs(4),
            },
        )
        .unwrap()
    }
    #[test]
    fn fixed_projection_is_identical_in_both_rounds_and_excludes_private_context() {
        let first = first();
        let body1: Value = serde_json::from_slice(first.body()).unwrap();
        let expected = "Request the boolean observation, then briefly report whether it matched.";
        assert_eq!(body1["messages"][0]["content"], expected);
        assert_eq!(body1["messages"].as_array().unwrap().len(), 1);
        let first_body = String::from_utf8(first.body().to_vec()).unwrap();
        for private in ["private-thread", "private-task", PATH, LOCAL_DATA] {
            assert!(!first_body.contains(private));
        }
        let observation = issued(first);
        let receipt = harness_read();
        let scope = scope();
        let b = binding(&observation, &scope, &receipt, LOCAL_DATA);
        let second = observation.continue_from(&b, receipt).unwrap();
        let body2: Value = serde_json::from_slice(second.body()).unwrap();
        assert_eq!(body2["messages"][0]["content"], expected);
        assert_eq!(body2["messages"][2]["content"], "{\"matches\":true}");
        let second_body = String::from_utf8(second.body().to_vec()).unwrap();
        for private in ["private-thread", "private-task", PATH, LOCAL_DATA] {
            assert!(!second_body.contains(private));
        }
    }

    #[test]
    fn receipt_mismatches_refuse_projection() {
        let scope = scope();
        let other = harness_read();
        for index in 0..8 {
            let receipt = harness_read();
            let o = issued(first());
            let mut stale = scope.clone();
            stale.revision += 1;
            let mut b = binding(&o, &scope, &receipt, LOCAL_DATA);
            match index {
                0 => b.scope = &stale,
                1 => b.provider_call_id = "wrong-id".into(),
                2 => b.first_body_sha256 = [0; 32],
                3 => b.session_id = other.session_id().into(),
                4 => b.host_call_id = "other-call".into(),
                5 => b.path = "other-path".into(),
                6 => b.verification_chain = other.verification_chain().into(),
                _ => b.terminal_chain = other.turn_end_chain().into(),
            };
            assert_eq!(o.continue_from(&b, receipt).err(), Some(Error::Denied));
        }
    }

    #[test]
    fn continuation_binds_scope_and_requires_distinct_consent() {
        let r = first();
        let old = consent(&r).wire;
        let o = issued(r);
        let s = harness_read();
        let scope = scope();
        let b = binding(&o, &scope, &s, "not the bytes");
        let next = o.continue_from(&b, s).unwrap();
        assert_eq!(old.check(&next.wire), Err(Error::Denied));
        let value: Value = serde_json::from_slice(next.body()).unwrap();
        assert_eq!(value["messages"][2]["tool_call_id"], "call_7");
        assert_eq!(value["messages"][2]["content"], "{\"matches\":false}");
        assert!(!String::from_utf8_lossy(next.body()).contains("private"));
        assert!(value.get("tools").is_none());
    }

    #[tokio::test]
    async fn same_bytes_cannot_replace_reserved_prepared_or_reuse_consent() {
        let original = first();
        let replacement = first();
        assert_eq!(original.body(), replacement.body());
        assert!(!std::ptr::eq(original.prepared(), replacement.prepared()));
        assert!(consent(&original).into_wire(&replacement).is_err());
        let permit = consent(&original);
        struct NeverVault;
        impl VaultBinding for NeverVault {
            fn credential(&self, _: Target) -> Result<reqwest::header::HeaderValue, Error> {
                panic!("replacement must not reach credentials")
            }
        }
        let (_tx, rx) = oneshot::channel();
        assert_eq!(
            propose(replacement, permit, &Allow, &NeverVault, rx)
                .await
                .err(),
            Some(AttemptError::BeforePost(Error::Denied))
        );
    }

    #[tokio::test]
    async fn real_transport_receives_reserved_object_before_cancel_without_network() {
        let r = first();
        let reserved_address = r.prepared() as *const Prepared as usize;
        let permit = consent(&r);
        struct NeverVault;
        impl VaultBinding for NeverVault {
            fn credential(&self, _: Target) -> Result<reqwest::header::HeaderValue, Error> {
                panic!("cancelled round must not touch credentials")
            }
        }
        super::super::PREPARED_SEEN.with(|seen| seen.set(0));
        let (tx, rx) = oneshot::channel();
        drop(tx); // selected before client creation, DNS, or any request
        assert_eq!(
            propose(r, permit, &Allow, &NeverVault, rx).await.err(),
            Some(AttemptError::BeforePost(Error::Cancelled))
        );
        super::super::PREPARED_SEEN.with(|seen| assert_eq!(seen.get(), reserved_address));
    }

    #[test]
    fn prepared_identity_survives_owned_round_moves() {
        let r = first();
        let address = r.prepared() as *const Prepared as usize;
        let permit = consent(&r);
        let moved = std::thread::spawn(move || {
            assert_eq!(address, r.prepared() as *const Prepared as usize);
            assert!(permit.into_wire(&r).is_ok());
        });
        moved.join().unwrap();
    }

    // A real HTTP loopback fixture, never a production endpoint override.
    // Exercise exact request bytes, existing bounded HTTP receive, decoder,
    // receipts and dispatch accounting; no production DNS, TLS or Vault access.
    async fn loopback<S, T>(
        r: &Round<S>,
        n: u8,
        gate: &dyn LiveRound,
        response: Vec<u8>,
        decode: impl FnOnce(&Prepared, &[u8]) -> Result<T, Error>,
        after_write: impl FnOnce() + Send + 'static,
    ) -> Result<T, AttemptError> {
        loopback_with_permit(r, n, consent(r), gate, response, decode, after_write).await
    }

    async fn loopback_with_permit<S, T>(
        r: &Round<S>,
        n: u8,
        bound: RoundConsent<S>,
        gate: &dyn LiveRound,
        response: Vec<u8>,
        decode: impl FnOnce(&Prepared, &[u8]) -> Result<T, Error>,
        after_write: impl FnOnce() + Send + 'static,
    ) -> Result<T, AttemptError> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let fence = bound.fence.clone();
        let permit = bound.into_wire(r).map_err(AttemptError::BeforePost)?;
        let check = LiveCheck {
            scope: r.scope(),
            round: n,
            target: r.target(),
            model: r.model(),
            digest: Sha256::digest(r.body()).into(),
            gate,
            fence,
        };
        check.recheck().map_err(AttemptError::BeforePost)?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let expected = r.body().to_vec();
        let worker = tokio::spawn(async move {
            let (mut io, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(&expected) {
                let mut buf = [0; 1024];
                let count = io.read(&mut buf).await.unwrap();
                assert_ne!(count, 0);
                bytes.extend_from_slice(&buf[..count]);
                assert!(bytes.len() < 32 * 1024);
            }
            assert!(bytes.starts_with(b"POST /v1/chat/completions HTTP/1.1"));
            assert!(!String::from_utf8_lossy(&bytes)
                .to_ascii_lowercase()
                .contains("authorization:"));
            after_write();
            io.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",response.len()).as_bytes()).await.unwrap();
            io.write_all(&response).await.unwrap();
        });
        permit.check(&r.wire).map_err(AttemptError::BeforePost)?;
        check.enter().map_err(AttemptError::BeforePost)?;
        let received = async {
            let res = super::super::builder(super::super::TOTAL)
                .build()
                .unwrap()
                .post(format!("http://{address}/v1/chat/completions"))
                .header("Content-Type", "application/json")
                .body(r.body().to_vec())
                .send()
                .await
                .map_err(super::super::network)?;
            let bytes = super::super::receive_bounded_body(res, r.target()).await?;
            decode(&r.wire, &bytes)
        }
        .await;
        worker.await.unwrap();
        check.result(received)
    }

    // Real L1 filesystem read within a disposable root, with no model call.
    fn harness_read() -> VerifiedHostRead {
        use inbharat_harness_core::{runtime::ResolvedAction, tools::ReadFileTool};
        use inbharat_harness_core::{
            CancellationToken, Capability, CapabilitySet, ExecutionLevel, HarnessBuilder,
            RunOptions, Value as HarnessValue,
        };
        let root = std::env::temp_dir().join(format!(
            "rc407-receipt-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = "private-receipt.txt";
        let file = root.join(path);
        std::fs::write(&file, LOCAL_DATA).unwrap();
        let harness = HarnessBuilder::local_embedded(&root)
            .unwrap()
            .register_tool(std::sync::Arc::new(ReadFileTool::default()))
            .unwrap()
            .build();
        let options = RunOptions {
            explicit_level: Some(ExecutionLevel::L1),
            capabilities: CapabilitySet::from_slice(&[Capability::FileRead]),
            pre_resolved_action: Some(ResolvedAction {
                tool_id: "fs.read".into(),
                arguments: std::collections::BTreeMap::from([(
                    "path".into(),
                    HarnessValue::String(path.into()),
                )]),
            }),
            native_tool_calls_only: true,
            ..RunOptions::default()
        };
        let result = harness.run_verified_host_read(&options, &CancellationToken::new());
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(&root).unwrap();
        result.unwrap().0
    }

    #[tokio::test]
    async fn two_http_rounds_use_one_matching_receipt_and_preserve_partial_usage() {
        let r = first();
        let (id, usage) = loopback(&r, 1, &Allow, proposed(), proposal, || {})
            .await
            .unwrap();
        assert_eq!(usage.input, Some(40));
        let o = observation(r, id, usage);
        let s = harness_read();
        let scope = scope();
        let b = binding(&o, &scope, &s, LOCAL_DATA);
        let round = o.continue_from(&b, s).unwrap();
        let bytes = String::from_utf8_lossy(round.body());
        assert!(bytes.contains("matches"));
        assert!(!bytes.contains("private-receipt.txt"));
        assert!(!bytes.contains(LOCAL_DATA));
        let result = loopback(&round, 2, &Allow, finish_data(), answer, || {})
            .await
            .unwrap();
        assert_eq!(result.text, "The result matched.");
        assert_eq!(
            result.usage,
            Usage {
                input: None,
                output: Some(3)
            }
        );
    }

    #[tokio::test]
    async fn revocation_and_rejected_reply_accounting_are_fail_closed() {
        struct Gate(AtomicBool);
        impl LiveRound for Gate {
            fn authorized(&self, _: &Scope, _: u8, _: Target, _: &str, _: [u8; 32]) -> bool {
                self.0.load(Ordering::SeqCst)
            }
        }
        let gate = std::sync::Arc::new(Gate(AtomicBool::new(true)));
        let r = first();
        let (id, usage) = loopback(&r, 1, &*gate, proposed(), proposal, || {})
            .await
            .unwrap();
        let o = observation(r, id, usage);
        let s = harness_read();
        let scope = scope();
        let b = binding(&o, &scope, &s, LOCAL_DATA);
        let round = o.continue_from(&b, s).unwrap();
        gate.0.store(false, Ordering::SeqCst);
        assert_eq!(
            loopback(&round, 2, &*gate, finish_data(), answer, || panic!(
                "revoked before POST"
            ))
            .await
            .err(),
            Some(AttemptError::BeforePost(Error::Denied))
        );
        gate.0.store(true, Ordering::SeqCst);
        let server = gate.clone();
        assert_eq!(
            loopback(&round, 2, &*gate, finish_data(), answer, move || server
                .0
                .store(false, Ordering::SeqCst))
            .await
            .err(),
            Some(AttemptError::OutcomeUnknown(Error::Denied))
        );
        let rejected = String::from_utf8(finish_data())
            .unwrap()
            .replace(MODEL, "alias-or-other-model");
        assert_eq!(
            loopback(&round, 2, &Allow, rejected.into_bytes(), answer, || {})
                .await
                .err(),
            Some(AttemptError::OutcomeUnknown(Error::ProtocolStage(
                "response_model"
            )))
        );
    }
    mod real_model_observation {
        use super::super::observation_model::{
            Authority, ExactRead, ExactRound, OneObservationModel, Rounds, Settlement,
        };
        use super::*;
        use inbharat_harness_core::providers::{
            ModelMessage, ModelProvider, ModelRequest, ModelRole,
        };
        use inbharat_harness_core::runtime::RootedHostReader;
        use inbharat_harness_core::{
            CancellationToken, Capability, CapabilitySet, ExecutionLevel, Failure, HarnessBuilder,
            HarnessResult, RunOptions,
        };
        use std::path::{Path, PathBuf};
        use std::sync::Mutex;

        struct Cred;
        impl VaultBinding for Cred {
            fn credential(&self, _: Target) -> Result<reqwest::header::HeaderValue, Error> {
                panic!("fixture never loads a credential")
            }
        }
        #[derive(Clone, Copy)]
        enum Mode {
            Complete,
            DenySecond,
            FailSecondSettlement,
            BounceFirst,
            CancelAfterFirstPost,
        }
        struct Host {
            state: Mutex<Vec<&'static str>>,
            scope: Scope,
            mode: Mode,
            approved_root: PathBuf,
            replay_marker: Option<PathBuf>,
            inspected: Mutex<Vec<(usize, u8, [u8; 32], String, Vec<u8>)>>,
        }
        impl LiveRound for Host {
            fn authorized(
                &self,
                scope: &Scope,
                round: u8,
                t: Target,
                model: &str,
                _: [u8; 32],
            ) -> bool {
                scope == &self.scope
                    && t == Target::OpenRouter
                    && model == MODEL
                    && (1..=2).contains(&round)
            }
        }
        impl Authority for Host {
            fn reserve(
                &self,
                round: &ExactRound<'_>,
                prepared: &Prepared,
                _: &RoundEntryControl,
            ) -> HarnessResult<Box<dyn VaultBinding + Send>> {
                assert!(self.authorized(
                    round.scope,
                    round.number,
                    round.target,
                    round.model,
                    round.digest
                ));
                assert_eq!(round.target, prepared.target);
                assert_eq!(round.model, prepared.model);
                assert_eq!(round.body, prepared.body);
                assert_eq!(
                    round.digest,
                    <[u8; 32]>::from(Sha256::digest(&prepared.body))
                );
                self.inspected.lock().unwrap().push((
                    prepared as *const Prepared as usize,
                    round.number,
                    round.digest,
                    round.model.to_owned(),
                    round.body.to_vec(),
                ));
                let body = String::from_utf8_lossy(round.body);
                assert!(
                    !body.contains(LOCAL_DATA)
                        && !body.contains(PATH)
                        && !body.contains("private-thread")
                        && !body.contains("fixed host invocation")
                );
                if round.number == 2 {
                    self.state.lock().unwrap().push("reserve-2");
                    if matches!(self.mode, Mode::DenySecond) {
                        return Err(Failure::invalid("fixture.reserve", "second round denied"));
                    }
                    assert!(body.contains("matches"));
                } else {
                    self.state.lock().unwrap().push("reserve-1");
                }
                if round.number == 1 {
                    if let Some(marker) = &self.replay_marker {
                        if std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(marker)
                            .is_err()
                        {
                            return Err(Failure::invalid(
                                "fixture.reserve",
                                "attempt already claimed",
                            ));
                        }
                    }
                }
                Ok(Box::new(Cred))
            }
            fn settle(
                &self,
                r: &ExactRound<'_>,
                entry: &RoundEntryControl,
                result: Settlement<'_>,
            ) -> HarnessResult<()> {
                let seen = self.inspected.lock().unwrap();
                let snapshot = seen.iter().find(|item| item.1 == r.number).unwrap();
                assert_eq!(
                    (r.digest, r.model, r.body),
                    (snapshot.2, snapshot.3.as_str(), snapshot.4.as_slice())
                );
                drop(seen);
                match result {
                    Settlement::Decoded(usage) if r.number == 1 => {
                        assert_eq!(usage.input, Some(40));
                        self.state.lock().unwrap().push("settle-1");
                    }
                    Settlement::Decoded(usage) => {
                        assert_eq!(usage.input, None);
                        assert_eq!(usage.output, Some(3));
                        self.state.lock().unwrap().push("settle-2");
                        if matches!(self.mode, Mode::FailSecondSettlement) {
                            return Err(Failure::invalid(
                                "fixture.settle",
                                "settlement unconfirmed",
                            ));
                        }
                    }
                    Settlement::PreventedBeforePost(proof) => {
                        assert!(entry.accepts(proof));
                        self.state.lock().unwrap().push("prevented");
                    }
                    Settlement::OutcomeUnknown
                        if matches!(self.mode, Mode::CancelAfterFirstPost) =>
                    {
                        self.state.lock().unwrap().push("unknown");
                    }
                    Settlement::OutcomeUnknown => panic!("fixture received unexpected unknown"),
                }
                Ok(())
            }
            fn require_read(&self, x: &ExactRead<'_>) -> HarnessResult<()> {
                if x.root != self.approved_root
                    || x.profile != RootedHostReader::PROFILE
                    || x.scope != &self.scope
                    || x.path != PATH
                    || x.provider_call != "call_7"
                {
                    return Err(Failure::invalid(
                        "fixture.read",
                        "root, scope or call unapproved",
                    ));
                }
                let mut ev = self.state.lock().unwrap();
                assert_eq!(ev.last(), Some(&"settle-1"));
                ev.push("read-admitted");
                Ok(())
            }
            fn verified_read<'a>(
                &self,
                x: &ExactRead<'a>,
                r: &VerifiedHostRead,
            ) -> HarnessResult<ReadBinding<'a>> {
                assert_eq!(r.output(), LOCAL_DATA);
                assert_eq!(x.root, self.approved_root);
                self.state.lock().unwrap().push("verified-read");
                Ok(ReadBinding {
                    scope: x.scope,
                    first_body_sha256: x.first_digest,
                    session_id: r.session_id().into(),
                    provider_call_id: x.provider_call.into(),
                    host_call_id: r.host_call_id().into(),
                    verification_chain: r.verification_chain().into(),
                    terminal_chain: r.turn_end_chain().into(),
                    path: PATH.into(),
                    expected_sha256: Sha256::digest(LOCAL_DATA.as_bytes()).into(),
                })
            }
            fn allow_sink(&self, s: &Scope) -> HarnessResult<()> {
                assert_eq!(s, &self.scope);
                self.state.lock().unwrap().push("allow-sink");
                Ok(())
            }
        }
        struct Fixture(Mode, Arc<Host>);
        impl Rounds for Fixture {
            fn proposed(
                &self,
                round: Round<First>,
                permit: RoundConsent<First>,
                gate: &dyn LiveRound,
                _: &dyn VaultBinding,
                cancel: &CancellationToken,
            ) -> Result<Observation, AttemptError> {
                assert_eq!(
                    self.1.inspected.lock().unwrap().last().unwrap().0,
                    round.prepared() as *const Prepared as usize
                );
                if matches!(self.0, Mode::BounceFirst) {
                    return Err(AttemptError::BeforePost(Error::Cancelled));
                }
                let cancel = cancel.clone();
                let cancel_after = matches!(self.0, Mode::CancelAfterFirstPost);
                let (id, usage) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(loopback_with_permit(
                        &round,
                        1,
                        permit,
                        gate,
                        proposed(),
                        proposal,
                        move || {
                            if cancel_after {
                                cancel.cancel(inbharat_harness_core::CancelCause::User);
                            }
                        },
                    ))?;
                Ok(observation(round, id, usage))
            }
            fn finished(
                &self,
                round: Round<Second>,
                permit: RoundConsent<Second>,
                gate: &dyn LiveRound,
                _: &dyn VaultBinding,
                _: &CancellationToken,
            ) -> Result<Answer, AttemptError> {
                assert_eq!(
                    self.1.inspected.lock().unwrap().last().unwrap().0,
                    round.prepared() as *const Prepared as usize
                );
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(loopback_with_permit(
                        &round,
                        2,
                        permit,
                        gate,
                        finish_data(),
                        answer,
                        || {},
                    ))
            }
        }
        const PROMPT: &str = "fixed host invocation";
        fn temp() -> PathBuf {
            let root = std::env::temp_dir().join(format!(
                "rc407-provider-observe-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join(PATH), LOCAL_DATA).unwrap();
            root
        }
        fn setup(
            root: &Path,
            mode: Mode,
            marker: Option<PathBuf>,
            authority_root: Option<PathBuf>,
        ) -> (Arc<OneObservationModel>, Arc<Host>) {
            let reader = RootedHostReader::new(root).unwrap();
            let approved_root = reader.root().to_path_buf();
            let host = Arc::new(Host {
                scope: scope(),
                state: Mutex::new(Vec::new()),
                mode,
                approved_root: authority_root.unwrap_or_else(|| approved_root.clone()),
                replay_marker: marker,
                inspected: Mutex::new(Vec::new()),
            });
            let model = Arc::new(
                OneObservationModel::new(
                    MODEL,
                    scope(),
                    PROMPT.into(),
                    100,
                    host.clone(),
                    approved_root,
                    reader,
                    PATH.into(),
                )
                .unwrap()
                .with_fixture_worker(Fixture(mode, host.clone())),
            );
            (model, host)
        }
        fn run_case(mode: Mode, expect: &[&'static str]) {
            let root = temp();
            let (model, host) = setup(&root, mode, None, None);
            let prompt = PROMPT;
            let outer = HarnessBuilder::local_embedded(&root)
                .unwrap()
                .register_model(model.clone())
                .unwrap()
                .build();
            let opts = RunOptions {
                explicit_level: Some(ExecutionLevel::L0),
                provider: model.id().into(),
                model: MODEL.into(),
                tools_veto: true,
                web_lane_veto: true,
                recovery_attempts: 0,
                capabilities: CapabilitySet::from_slice(&[Capability::Model]),
                ..RunOptions::default()
            };
            let result = outer.run(prompt, &opts, &CancellationToken::new());
            assert!(
                outer.run(prompt, &opts, &CancellationToken::new()).is_err(),
                "attempt is not reusable"
            );
            std::fs::remove_dir_all(root).unwrap();
            assert_eq!(*host.state.lock().unwrap(), expect);
            if matches!(mode, Mode::Complete) {
                assert_eq!(result.unwrap().0.output, "The result matched.");
            } else {
                assert!(result.is_err());
            }
        }
        #[test]
        fn actual_model_provider_completes_two_http_rounds_and_one_harness_read() {
            run_case(
                Mode::Complete,
                &[
                    "reserve-1",
                    "settle-1",
                    "read-admitted",
                    "verified-read",
                    "reserve-2",
                    "settle-2",
                    "allow-sink",
                ],
            );
        }
        #[test]
        fn exact_second_authority_and_settlement_are_both_required() {
            run_case(
                Mode::DenySecond,
                &[
                    "reserve-1",
                    "settle-1",
                    "read-admitted",
                    "verified-read",
                    "reserve-2",
                ],
            );
            run_case(
                Mode::FailSecondSettlement,
                &[
                    "reserve-1",
                    "settle-1",
                    "read-admitted",
                    "verified-read",
                    "reserve-2",
                    "settle-2",
                ],
            );
        }
        #[test]
        fn prevented_first_round_cannot_read_or_attempt_round_two() {
            run_case(Mode::BounceFirst, &["reserve-1", "prevented"]);
        }
        #[test]
        fn entered_first_round_cancellation_is_unknown_and_never_reads() {
            run_case(Mode::CancelAfterFirstPost, &["reserve-1", "unknown"]);
        }
        fn request(model: &OneObservationModel) -> ModelRequest {
            ModelRequest {
                request_id: "fixture".into(),
                provider: model.id().into(),
                model: MODEL.into(),
                system: String::new(),
                messages: vec![ModelMessage {
                    role: ModelRole::User,
                    content: PROMPT.into(),
                }],
                tools: Vec::new(),
                attachments: Vec::new(),
                max_output_bytes: 1024,
            }
        }
        #[test]
        fn different_configured_root_is_denied_before_read_even_for_same_relative_path() {
            let a = temp();
            let b = temp();
            std::fs::write(b.join(PATH), "wrong root").unwrap();
            let authority_root = RootedHostReader::new(&b).unwrap().root().to_path_buf();
            let (model, host) = setup(&a, Mode::Complete, None, Some(authority_root.clone()));
            assert!(OneObservationModel::new(
                MODEL,
                scope(),
                PROMPT.into(),
                100,
                host.clone(),
                authority_root.clone(),
                RootedHostReader::new(&a).unwrap(),
                PATH.into()
            )
            .is_err());
            assert!(RootedHostReader::new(&a)
                .unwrap()
                .read(&authority_root, PATH, &CancellationToken::new())
                .is_err());
            assert!(model
                .stream(
                    &request(&model),
                    &CancellationToken::new(),
                    &mut |_| panic!("no output")
                )
                .is_err());
            assert_eq!(*host.state.lock().unwrap(), ["reserve-1", "settle-1"]);
            std::fs::remove_dir_all(a).unwrap();
            std::fs::remove_dir_all(b).unwrap();
        }
        #[test]
        fn error_or_cancel_after_sink_permission_is_not_a_delivered_model_response() {
            let root = temp();
            for cancel_in_sink in [false, true] {
                let (model, host) = setup(&root, Mode::Complete, None, None);
                let cancel = CancellationToken::new();
                let mut invocations = 0;
                let result = model.stream(&request(&model), &cancel, &mut |_| {
                    invocations += 1;
                    if cancel_in_sink {
                        cancel.cancel(inbharat_harness_core::CancelCause::User);
                        Ok(())
                    } else {
                        Err(Failure::invalid("fixture.sink", "sink failed"))
                    }
                });
                assert!(result.is_err());
                assert_eq!(invocations, 1);
                assert_eq!(host.state.lock().unwrap().last(), Some(&"allow-sink"));
            }
            std::fs::remove_dir_all(root).unwrap();
        }
        #[test]
        fn replacement_checks_authority_not_the_new_instance_flag() {
            let root = temp();
            let marker = root.join("test-attempt-marker");
            let (model, host) = setup(&root, Mode::Complete, Some(marker.clone()), None);
            assert!(model
                .stream(&request(&model), &CancellationToken::new(), &mut |_| Ok(()))
                .is_ok());
            drop(model);
            drop(host);
            // Disk marker fixture opened by a fresh port after reconstruction;
            // not the production attempt journal or crash-barrier semantics.
            let (other, host) = setup(&root, Mode::Complete, Some(marker), None);
            assert!(other
                .stream(
                    &request(&other),
                    &CancellationToken::new(),
                    &mut |_| panic!("replayed")
                )
                .is_err());
            assert_eq!(*host.state.lock().unwrap(), ["reserve-1"]);
            std::fs::remove_dir_all(root).unwrap();
        }
        #[test]
        fn impossible_read_shape_stops_before_reservation_or_network() {
            let root = temp();
            for path in [
                "../elsewhere.txt",
                "nested/../../elsewhere.txt",
                "bad\0path",
                ".",
            ] {
                let reader = RootedHostReader::new(&root).unwrap();
                let canonical = reader.root().to_path_buf();
                assert!(reader
                    .read(&canonical, path, &CancellationToken::new())
                    .is_err());
                let host = Arc::new(Host {
                    scope: scope(),
                    state: Mutex::new(Vec::new()),
                    mode: Mode::BounceFirst,
                    approved_root: canonical.clone(),
                    replay_marker: None,
                    inspected: Mutex::new(Vec::new()),
                });
                let model = OneObservationModel::new(
                    MODEL,
                    scope(),
                    PROMPT.into(),
                    100,
                    host.clone(),
                    canonical,
                    reader,
                    path.into(),
                )
                .unwrap()
                .with_fixture_worker(Fixture(Mode::BounceFirst, host.clone()));
                assert!(model
                    .stream(
                        &request(&model),
                        &CancellationToken::new(),
                        &mut |_| panic!("no output")
                    )
                    .is_err());
                assert!(host.state.lock().unwrap().is_empty());
            }
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}
