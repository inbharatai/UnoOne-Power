//! Cloud-only ModelProvider for one bounded, independently authorized read.
//! This module supplies execution, not the missing durable admission port.
use super::*;
use inbharat_harness_core::providers::{
    FinishReason, ModelChunk, ModelProvider, ModelRequest, ModelResponse, ModelRole,
};
use inbharat_harness_core::{
    runtime::RootedHostReader, CancellationToken, ErrorCode, Failure, FailureClass, HarnessResult,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

pub(crate) struct ExactRound<'a> {
    pub scope: &'a Scope,
    pub number: u8,
    pub target: Target,
    pub model: &'a str,
    pub digest: [u8; 32],
    pub body: &'a [u8],
}

pub(crate) enum Settlement<'a> {
    Decoded(&'a Usage),
    PreventedBeforePost(NeverEntered<'a>),
    OutcomeUnknown,
}

/// Native host must independently implement all gates with the task's
/// original authorization & real durable receipts. No fixture implementation
/// is exposed to a production build and no legacy BYOK offer satisfies this.
pub(crate) trait Authority: LiveRound + Send + Sync {
    /// Inspect and reserve this exact Prepared while it is borrowed. `round`
    /// is the immutable post-execution settlement snapshot, not a substitute
    /// for inspecting the Prepared or the host's independent authorization.
    fn reserve(
        &self,
        round: &ExactRound<'_>,
        prepared: &Prepared,
        exact_entry: &RoundEntryControl,
    ) -> HarnessResult<Box<dyn VaultBinding + Send>>;
    fn settle(
        &self,
        round: &ExactRound<'_>,
        exact_entry: &RoundEntryControl,
        state: Settlement<'_>,
    ) -> HarnessResult<()>;
    fn require_read(&self, exact: &ExactRead<'_>) -> HarnessResult<()>;
    /// Must match the same bound rooted execution and authorized projection.
    fn verified_read<'a>(
        &self,
        exact: &ExactRead<'a>,
        receipt: &VerifiedHostRead,
    ) -> HarnessResult<ReadBinding<'a>>;
    /// Pre-sink authorization only, never a delivered-to-Chat receipt.
    fn allow_sink(&self, scope: &Scope) -> HarnessResult<()>;
}

pub(crate) struct ExactRead<'a> {
    pub scope: &'a Scope,
    pub first_digest: [u8; 32],
    pub provider_call: &'a str,
    pub root: &'a Path,
    pub profile: &'static str,
    pub path: &'a str,
}

// No endpoint replacement in production. Fixture implementation of this
// private port is confined to the test-only sibling below.
pub(super) trait Rounds: Send + Sync {
    fn proposed(
        &self,
        round: Round<First>,
        permit: RoundConsent<First>,
        live: &dyn LiveRound,
        vault: &dyn VaultBinding,
        cancel: &CancellationToken,
    ) -> Result<Observation, AttemptError>;
    fn finished(
        &self,
        round: Round<Second>,
        permit: RoundConsent<Second>,
        live: &dyn LiveRound,
        vault: &dyn VaultBinding,
        cancel: &CancellationToken,
    ) -> Result<Answer, AttemptError>;
}
struct Native;
impl Rounds for Native {
    fn proposed(
        &self,
        r: Round<First>,
        p: RoundConsent<First>,
        live: &dyn LiveRound,
        v: &dyn VaultBinding,
        c: &CancellationToken,
    ) -> Result<Observation, AttemptError> {
        worker(c, |stop| propose(r, p, live, v, stop))
    }
    fn finished(
        &self,
        r: Round<Second>,
        p: RoundConsent<Second>,
        live: &dyn LiveRound,
        v: &dyn VaultBinding,
        c: &CancellationToken,
    ) -> Result<Answer, AttemptError> {
        worker(c, |stop| finish(r, p, live, v, stop))
    }
}
fn worker<T: Send, F, Fut>(cancel: &CancellationToken, run: F) -> Result<T, AttemptError>
where
    F: FnOnce(oneshot::Receiver<()>) -> Fut + Send,
    Fut: std::future::Future<Output = Result<T, AttemptError>>,
{
    std::thread::scope(|threads| {
        std::thread::Builder::new()
            .spawn_scoped(threads, move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| AttemptError::BeforePost(Error::Network))?;
                rt.block_on(async move {
                    let (stop, rx) = oneshot::channel();
                    let watcher = tokio::spawn({
                        let c = cancel.clone();
                        async move {
                            while !c.is_cancelled() {
                                tokio::time::sleep(Duration::from_millis(20)).await;
                            }
                            let _ = stop.send(());
                        }
                    });
                    let result = run(rx).await;
                    watcher.abort();
                    result
                })
            })
            .map_err(|_| AttemptError::BeforePost(Error::Network))?
            .join()
            .map_err(|_| AttemptError::OutcomeUnknown(Error::Network))?
    })
}

struct CancelGate<'a> {
    host: &'a dyn Authority,
    cancel: &'a CancellationToken,
}
impl LiveRound for CancelGate<'_> {
    fn authorized(&self, s: &Scope, n: u8, t: Target, m: &str, d: [u8; 32]) -> bool {
        !self.cancel.is_cancelled() && self.host.authorized(s, n, t, m, d)
    }
}

fn hold(message: &'static str) -> Failure {
    Failure::new(
        ErrorCode::PermissionDenied,
        FailureClass::Policy,
        "cloud.observation",
        message,
    )
}

pub(crate) struct OneObservationModel {
    model: String,
    scope: Scope,
    expected_request: String,
    limit: u32,
    unused: Mutex<bool>,
    host: Arc<dyn Authority>,
    reader: RootedHostReader,
    read_path: String,
    worker: Box<dyn Rounds>,
}

impl OneObservationModel {
    pub(crate) fn new(
        model: &str,
        scope: Scope,
        expected_request: String,
        limit: u32,
        host: Arc<dyn Authority>,
        approved_root: PathBuf,
        reader: RootedHostReader,
        read_path: String,
    ) -> HarnessResult<Self> {
        Round::<First>::new(
            scope.clone(),
            Target::OpenRouter,
            model,
            ObservationRequest::ReportMatch,
            limit,
        )
        .map_err(|_| hold("The exact observation route is not supported"))?;
        if expected_request.is_empty() || expected_request.len() > 16 * 1024 {
            return Err(hold("Missing fixed host request"));
        }
        if approved_root != reader.root() || read_path.is_empty() {
            return Err(hold(
                "The approved root does not match the observation broker",
            ));
        }
        Ok(Self {
            model: model.into(),
            scope,
            expected_request,
            limit,
            unused: Mutex::new(true),
            host,
            reader,
            read_path,
            worker: Box::new(Native),
        })
    }

    #[cfg(test)]
    pub(super) fn with_fixture_worker(mut self, worker: impl Rounds + 'static) -> Self {
        self.worker = Box::new(worker);
        self
    }

    fn exchange<S, T>(
        &self,
        r: Round<S>,
        n: u8,
        cancel: &CancellationToken,
        call: impl FnOnce(
            Round<S>,
            RoundConsent<S>,
            &dyn LiveRound,
            &dyn VaultBinding,
            &CancellationToken,
        ) -> Result<T, AttemptError>,
        usage: impl Fn(&T) -> &Usage,
    ) -> HarnessResult<T> {
        cancel.check("cloud.observation.reserve")?;
        let scope = r.scope().clone();
        if scope != self.scope {
            return Err(hold("Prepared round does not match its host scope"));
        }
        let model = r.model().to_owned();
        let body = r.body().to_vec();
        let request = ExactRound {
            scope: &scope,
            number: n,
            target: r.target(),
            model: &model,
            digest: Sha256::digest(&body).into(),
            body: &body,
        };
        let permit = RoundConsent::bind(
            &r,
            Consent {
                target: request.target,
                authorized_body: body.clone(),
                deadline: tokio::time::Instant::now() + Duration::from_secs(150),
            },
        )
        .map_err(|_| hold("Cannot prepare exact request"))?;
        let entry = permit.entry_control();
        // The authority borrows the actual owned Prepared, not a reconstruction.
        // It must not retain the borrow beyond reservation. Settlement uses the
        // separate immutable snapshot after the execution has been consumed.
        let vault = self.host.reserve(&request, r.prepared(), &entry)?;
        let live = CancelGate {
            host: self.host.as_ref(),
            cancel,
        };
        let result = if cancel.is_cancelled() {
            Err(AttemptError::BeforePost(Error::Cancelled))
        } else {
            call(r, permit, &live, vault.as_ref(), cancel)
        };
        let state = match &result {
            Ok(value)
                if !cancel.is_cancelled()
                    && self.host.authorized(
                        request.scope,
                        n,
                        request.target,
                        request.model,
                        request.digest,
                    ) =>
            {
                Settlement::Decoded(usage(value))
            }
            Err(AttemptError::BeforePost(_)) => entry
                .prevent_entry()
                .map_or(Settlement::OutcomeUnknown, Settlement::PreventedBeforePost),
            _ => Settlement::OutcomeUnknown,
        };
        let accepted = matches!(state, Settlement::Decoded(_));
        self.host.settle(&request, &entry, state)?;
        if !accepted {
            return Err(hold(
                "Provider round not confirmed; inspect attempt receipts before retrying",
            ));
        }
        result.map_err(|_| hold("Provider round not confirmed"))
    }
}

impl ModelProvider for OneObservationModel {
    fn id(&self) -> &str {
        "unoone-cloud-verified-observation"
    }
    fn models(&self) -> Vec<String> {
        vec![self.model.clone()]
    }
    fn stream(
        &self,
        r: &ModelRequest,
        c: &CancellationToken,
        sink: &mut dyn FnMut(ModelChunk) -> HarnessResult<()>,
    ) -> HarnessResult<ModelResponse> {
        let mut once = self
            .unused
            .try_lock()
            .map_err(|_| hold("Observation already in progress"))?;
        if !std::mem::replace(&mut *once, false) {
            return Err(hold("Observation cannot be replayed"));
        }
        drop(once);
        if r.provider != self.id()
            || r.model != self.model
            || !r.tools.is_empty()
            || !r.attachments.is_empty()
            || !matches!(r.messages.as_slice(),[m] if m.role==ModelRole::User && m.content==self.expected_request)
        {
            return Err(hold("Observation request no longer matches its host stage"));
        }
        // A malformed path cannot spend a provider round. This does not
        // inspect the file or convey the separate local/disclosure grant.
        self.reader
            .validate_read_shape(self.reader.root(), &self.read_path)?;
        let first = Round::<First>::new(
            self.scope.clone(),
            Target::OpenRouter,
            &self.model,
            ObservationRequest::ReportMatch,
            self.limit,
        )
        .map_err(|_| hold("The exact observation route is not supported"))?;
        let digest = Sha256::digest(first.body()).into();
        let o = self.exchange(
            first,
            1,
            c,
            |r, p, l, v, c| self.worker.proposed(r, p, l, v, c),
            |o| &o.usage,
        )?;
        let provider_call = o.call_id().to_owned();
        let exact = ExactRead {
            scope: &self.scope,
            first_digest: digest,
            provider_call: &provider_call,
            root: self.reader.root(),
            profile: RootedHostReader::PROFILE,
            path: &self.read_path,
        };
        self.host.require_read(&exact)?;
        c.check("cloud.observation.read")?;
        let receipt = self.reader.read(exact.root, exact.path, c)?;
        let binding = self.host.verified_read(&exact, &receipt)?;
        let second = o
            .continue_from(&binding, receipt)
            .map_err(|_| hold("Host observation receipt mismatched"))?;
        let answer = self.exchange(
            second,
            2,
            c,
            |r, p, l, v, c| self.worker.finished(r, p, l, v, c),
            |a| &a.usage,
        )?;
        if answer.text.len() > r.max_output_bytes {
            return Err(hold("Observation exceeds delivery limit"));
        }
        self.host.allow_sink(&self.scope)?;
        // Per-round usage (including nulls) is settled by the host. Do not
        // report second-round-only counts as the whole ModelProvider request.
        for chunk in [
            ModelChunk::Start { block: 0 },
            ModelChunk::TextDelta {
                block: 0,
                text: answer.text.clone(),
            },
            ModelChunk::End { block: 0 },
            ModelChunk::Finish {
                reason: FinishReason::Stop,
            },
        ] {
            c.check("cloud.observation.deliver")?;
            sink(chunk)?;
        }
        c.check("cloud.observation.delivered")?;
        Ok(ModelResponse {
            text: answer.text,
            finish: FinishReason::Stop,
            input_units: None,
            output_units: None,
            provider_request_id: None,
        })
    }
}
