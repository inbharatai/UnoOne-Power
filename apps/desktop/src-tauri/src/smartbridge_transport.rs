//! Internal bounded provider transport. No IPC, automatic dispatch, stored
//! secrets, retries, history or policy implementation.
//! The trusted backend owns authorization, attempt identity, revocation, billing
//! reconciliation and provenance. Treat all returned text as untrusted data.
#![allow(dead_code)]
use reqwest::{header, Client};
use serde::Deserialize;
use serde_json::json;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{
    sync::{oneshot, Semaphore},
    time::{timeout, Instant},
};

// Application memory bounds, NOT evidence of provider/model support.
pub(crate) const CLOUD_INPUT: usize = 128 * 1024;
pub(crate) const CLOUD_TOKENS: u32 = 32 * 1024;
const CLOUD_OUTPUT: usize = 256 * 1024;
pub(crate) const CLOUD_RESPONSE: usize = 1024 * 1024;
pub(crate) const OPENROUTER_IMAGE_MODELS: &str = "https://openrouter.ai/api/v1/images/models";
pub(crate) const OPENROUTER_IMAGE_ENDPOINT: &str = "https://openrouter.ai/api/v1/images";
const IMAGE_RESPONSE_BOUND: usize = 32 * 1024 * 1024;
const INPUT: usize = 32 * 1024;
const REQUEST: usize = 64 * 1024;
const RESPONSE: usize = 256 * 1024;
const OUTPUT: usize = 64 * 1024;
const TOTAL: Duration = Duration::from_secs(45);
// Discovery stays short. A hosted inference can legitimately take longer,
// especially for a large owner-requested response. The send remains bounded,
// cancellable, one-shot and subject to the exact prepared request.
const CLOUD_INFERENCE_TOTAL: Duration = Duration::from_secs(300);
static SLOTS: Semaphore = Semaphore::const_new(4);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Target {
    Groq,
    OpenRouter,
    Mistral,
    OllamaCloud,
    OllamaLocal,
    LmStudioLocal,
    Sarvam,
}
impl Target {
    fn response_bound(self) -> usize {
        if self.local() {
            RESPONSE
        } else {
            CLOUD_RESPONSE
        }
    }
    fn text_bound(self) -> usize {
        if self.local() {
            OUTPUT
        } else {
            CLOUD_OUTPUT
        }
    }
    pub(crate) fn endpoint(self) -> &'static str {
        match self {
            Self::Groq => "https://api.groq.com/openai/v1/chat/completions",
            Self::OpenRouter => "https://openrouter.ai/api/v1/chat/completions",
            Self::Mistral => "https://api.mistral.ai/v1/chat/completions",
            Self::OllamaCloud => "https://ollama.com/v1/chat/completions",
            Self::OllamaLocal => "http://127.0.0.1:11434/api/chat",
            Self::LmStudioLocal => "http://127.0.0.1:1234/v1/chat/completions",
            Self::Sarvam => "https://api.sarvam.ai/v2/chat/completions",
        }
    }
    pub(crate) fn models_endpoint(self) -> &'static str {
        match self {
            Self::Groq => "https://api.groq.com/openai/v1/models",
            Self::OpenRouter => "https://openrouter.ai/api/v1/models?output_modalities=text&endpoints=%2Fapi%2Fv1%2Fchat%2Fcompletions",
            Self::Mistral => "https://api.mistral.ai/v1/models",
            Self::OllamaCloud => "https://ollama.com/api/tags",
            Self::OllamaLocal => "http://127.0.0.1:11434/api/tags",
            Self::LmStudioLocal => "http://127.0.0.1:1234/v1/models",
            Self::Sarvam => "https://api.sarvam.ai/v2/models",
        }
    }
    fn local(self) -> bool {
        matches!(self, Self::OllamaLocal | Self::LmStudioLocal)
    }
    fn local_port(self) -> Option<u16> {
        match self {
            Self::OllamaLocal => Some(11434),
            Self::LmStudioLocal => Some(1234),
            _ => None,
        }
    }
}

pub(crate) fn inference_timeout(target: Target) -> Duration {
    if target.local() {
        TOTAL
    } else {
        CLOUD_INFERENCE_TOTAL
    }
}

pub(crate) fn cloud_run_budget() -> Duration {
    // The Harness budget spans the reviewed offer as well as the provider
    // request. Keep it longer than either phase so the shorter, phase-specific
    // deadlines remain authoritative and a valid hosted reply can be delivered.
    Duration::from_secs(140) + CLOUD_INFERENCE_TOTAL + Duration::from_secs(15)
}
pub(crate) fn error_is_definitive_rejection(error: &Error) -> bool {
    matches!(
        error,
        Error::Denied
            | Error::InvalidInput
            | Error::IsolationRequired
            | Error::Busy
            | Error::UnsafeDns
            | Error::Http(400 | 401 | 403 | 404 | 422 | 429)
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Error {
    InvalidInput,
    Denied,
    IsolationRequired,
    Busy,
    Cancelled,
    Timeout,
    UnsafeDns,
    Network,
    Http(u16),
    TooLarge,
    Protocol,
    // A fixed, nonsecret stage identifier. Never include provider bytes here.
    ProtocolStage(&'static str),
}

/// No Debug, serde or public constructor for arbitrary wire bytes.
pub(crate) struct Prepared {
    target: Target,
    model: String,
    body: Vec<u8>,
    limit: u32,
    input_bytes: usize,
}
pub(crate) fn model_matches(requested: &str, reported: &str) -> bool {
    if requested.is_empty() {
        return false;
    }
    let requested = requested.strip_prefix("models/").unwrap_or(requested);
    let reported = reported.strip_prefix("models/").unwrap_or(reported);
    reported == requested
        || reported.strip_prefix(requested).is_some_and(|suffix| {
            suffix.starts_with('-')
                && suffix[1..]
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '-')
        })
}

pub(crate) fn sarvam_reasoning_effort(model: &str) -> Option<serde_json::Value> {
    match model {
        "sarvam-105b" => Some(serde_json::Value::Null),
        "deepseekv4.1-flash-1017"
        | "deepseekv4.1-flash-1017-interactive"
        | "deepseekv4.1-flash-1214"
        | "qwen38-27b" => Some(json!("none")),
        "glm5.3" | "glm5.3-flash" | "kimi-k3.1-pro" => Some(json!("low")),
        _ => None,
    }
}

pub(crate) fn model_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-:/".contains(&b))
        && !s.contains("..")
        && !s.contains("//")
        && !s.ends_with('/')
}
fn local_model(s: &str) -> bool {
    model_id(s)
        && !s.contains('/')
        && !s.to_ascii_lowercase().contains("cloud")
        && s.matches(':').count() <= 1
        && !s.ends_with(':')
}
impl Prepared {
    pub(crate) fn new(target: Target, model: &str, text: &str, limit: u32) -> Result<Self, Error> {
        if limit == 0 || limit > CLOUD_TOKENS {
            return Err(Error::InvalidInput);
        }
        Self::build(target, model, text, limit)
    }
    pub(crate) fn direct(
        target: Target,
        model: &str,
        text: &str,
        output: u32,
    ) -> Result<Self, Error> {
        if output != 0
            && !matches!(
                target,
                Target::OpenRouter | Target::OllamaCloud | Target::Sarvam
            )
        {
            return Self::new(target, model, text, output);
        }
        if output == 0
            && !matches!(
                target,
                Target::OpenRouter | Target::OllamaCloud | Target::Sarvam
            )
        {
            return Err(Error::InvalidInput);
        }
        Self::build(target, model, text, output)
    }
    /// A short file contribution needs a bound on total generated tokens,
    /// including reasoning. Ordinary Cloud chat keeps its own allowance.
    pub(crate) fn file_direct(
        target: Target,
        model: &str,
        text: &str,
        limit: u32,
    ) -> Result<Self, Error> {
        if !(1..=16_384).contains(&limit) {
            return Err(Error::InvalidInput);
        }
        let mut prepared = Self::direct(target, model, text, limit)?;
        if target == Target::OllamaCloud {
            let mut body: serde_json::Value =
                serde_json::from_slice(&prepared.body).map_err(|_| Error::InvalidInput)?;
            let object = body.as_object_mut().ok_or(Error::InvalidInput)?;
            if object.remove("max_tokens") != Some(json!(limit))
                || object.contains_key("max_completion_tokens")
            {
                return Err(Error::InvalidInput);
            }
            object.insert("max_completion_tokens".into(), json!(limit));
            prepared.body = serde_json::to_vec(&body).map_err(|_| Error::InvalidInput)?;
            if prepared.body.len() > 2 * CLOUD_INPUT {
                return Err(Error::TooLarge);
            }
        }
        Ok(prepared)
    }
    fn build(target: Target, model: &str, text: &str, limit: u32) -> Result<Self, Error> {
        let (input, tokens, request) = if target.local() {
            (INPUT, 4096, REQUEST)
        } else {
            (CLOUD_INPUT, u32::MAX, 2 * CLOUD_INPUT)
        };
        if !model_id(model)
            || limit > tokens
            || text.len() > input
            || text.trim().is_empty()
            || text.contains('\0')
        {
            return Err(Error::InvalidInput);
        }
        let mut value =
            json!({"model":model,"stream":false,"messages":[{"role":"user","content":text}]});
        match target {
            Target::Groq
            | Target::OpenRouter
            | Target::OllamaCloud
            | Target::Mistral
            | Target::LmStudioLocal
            | Target::Sarvam => {
                if limit != 0 {
                    value["max_tokens"] = json!(limit);
                }
            }
            Target::OllamaLocal => {
                // A name check can deny, never prove locality. Even ordinary tags can proxy.
                if !local_model(model) {
                    return Err(Error::InvalidInput);
                }
                value["stream"] = json!(true);
                value["think"] = json!(false);
                value["options"] = json!({"num_predict":limit});
            }
        }
        if target == Target::OpenRouter {
            value["provider"] = json!({"allow_fallbacks":false});
        }
        if target == Target::Sarvam {
            if let Some(effort) = sarvam_reasoning_effort(model) {
                value["reasoning_effort"] = effort;
            }
        }
        let body = serde_json::to_vec(&value).map_err(|_| Error::InvalidInput)?;
        if body.len() > request {
            return Err(Error::TooLarge);
        }
        Ok(Self {
            target,
            model: model.into(),
            body,
            limit,
            input_bytes: text.len(),
        })
    }
    pub(crate) fn limit(&self) -> u32 {
        self.limit
    }
    pub(crate) fn payload(&self) -> &[u8] {
        &self.body
    }
    pub(crate) fn target(&self) -> Target {
        self.target
    }
    pub(crate) fn model(&self) -> &str {
        &self.model
    }
    pub(crate) fn input_bytes(&self) -> usize {
        self.input_bytes
    }
}

/// Single-use snapshot supplied ONLY by the backend policy engine after
/// reviewing the exact POST body and target for this attempt. Not an IPC DTO.
pub(crate) struct Consent {
    pub(crate) target: Target,
    pub(crate) authorized_body: Vec<u8>,
    // Last dispatch time; also the hard lease boundary for local targets.
    pub(crate) deadline: Instant,
}
impl Consent {
    fn check(&self, r: &Prepared) -> Result<(), Error> {
        if self.target != r.target || self.authorized_body != r.body {
            return Err(Error::Denied);
        }
        if Instant::now() >= self.deadline {
            return Err(Error::Timeout);
        }
        Ok(())
    }
}
/// Independent trusted evidence, NOT a flag, model-name check or daemon claim.
/// A future backend must hold an enforced no-egress lease for this exact
/// listener/process and pinned local model through completion, including any
/// residual daemon work after cancellation. No production implementation here.
pub(crate) trait IsolationLease: Sync {
    fn covers(&self, endpoint: &str, model: &str, through: Instant) -> bool;
}
fn isolation(r: &Prepared, c: &Consent, lease: Option<&dyn IsolationLease>) -> Result<(), Error> {
    if r.target.local()
        && !lease.is_some_and(|l| l.covers(r.target.endpoint(), &r.model, c.deadline))
    {
        return Err(Error::IsolationRequired);
    }
    Ok(())
}

// Deliberately narrow global unicast only. Reject an entire mixed answer set.
fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            !matches!(a, 0 | 10 | 127 | 224..=255)
                && !matches!(
                    (a, b),
                    (100, 64..=127) | (169, 254) | (172, 16..=31) | (192, 0 | 168) | (198, 18 | 19)
                )
                && !matches!((a, b, c), (192, 88, 99) | (198, 51, 100) | (203, 0, 113))
                && [a, b, c, d] != [168, 63, 129, 16]
        }
        IpAddr::V6(ip) => {
            let [a, b, ..] = ip.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(a, 0x2002 | 0x3ffe | 0x3fff)
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
        }
    }
}
fn safe_set(addrs: &[SocketAddr]) -> bool {
    (1..=16).contains(&addrs.len())
        && addrs.iter().all(|a| {
            a.port() == 443 && public(a.ip()) && !matches!(a,SocketAddr::V6(v) if v.scope_id()!=0)
        })
}
fn builder(total: Duration) -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .http1_only()
        .pool_max_idle_per_host(0)
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .min_tls_version(reqwest::tls::Version::TLS_1_2)
        .connect_timeout(Duration::from_secs(5))
        .timeout(total)
}
async fn client(t: Target, total: Duration) -> Result<Client, Error> {
    let mut b = builder(total);
    if !t.local() {
        let url = reqwest::Url::parse(t.endpoint()).map_err(|_| Error::Denied)?;
        let host = url.host_str().ok_or(Error::Denied)?;
        let addrs: Vec<_> = timeout(Duration::from_secs(4), tokio::net::lookup_host((host, 443)))
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::UnsafeDns)?
            .filter(|a| {
                a.port() == 443
                    && public(a.ip())
                    && !matches!(a, SocketAddr::V6(v) if v.scope_id() != 0)
            })
            .take(16)
            .collect();
        if !safe_set(&addrs) {
            return Err(Error::UnsafeDns);
        }
        // Per-attempt client pins the result; keep the hostname for SNI and TLS checks.
        b = b.https_only(true).resolve_to_addrs(host, &addrs);
    } else {
        b = b.local_address(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    }
    b.build().map_err(network)
}

// Shared by hosted tag discovery and hosted text inference. Never used for loopback.
fn hosted_auth(
    request: reqwest::RequestBuilder,
    raw: &[u8],
) -> Result<reqwest::RequestBuilder, Error> {
    let mut value = header::HeaderValue::from_bytes(&[b"Bearer ".as_slice(), raw].concat())
        .map_err(|_| Error::Denied)?;
    value.set_sensitive(true);
    Ok(request.header(header::AUTHORIZATION, value))
}

/// Read-only provider qualification. It never sends a prompt, reserves spend,
/// uploads memory, follows redirects, or accepts arbitrary endpoint URLs.
pub(crate) async fn discover_models(
    target: Target,
    api_key: Option<&[u8]>,
) -> Result<(ModelList, Vec<(String, ModelCaps)>), Error> {
    if target.local() != api_key.is_none() {
        return Err(Error::Denied);
    }
    let client = client(target, TOTAL).await?;
    let mut request = client
        .get(target.models_endpoint())
        .header(header::ACCEPT, "application/json")
        .header(header::ACCEPT_ENCODING, "identity");
    let mut secret_header = None;
    if let Some(key) = api_key {
        if !(8..=4096).contains(&key.len()) || !key.iter().all(u8::is_ascii_graphic) {
            return Err(Error::Denied);
        }
        let mut value = header::HeaderValue::from_bytes(key).map_err(|_| Error::Denied)?;
        value.set_sensitive(true);
        secret_header = Some(value);
    }
    if let Some(mut value) = secret_header {
        value.set_sensitive(true);
        match target {
            Target::OllamaLocal => return Err(Error::Denied),
            Target::OllamaCloud => request = hosted_auth(request, value.as_bytes())?,
            Target::Sarvam => request = request.header("api-subscription-key", value),
            _ => {
                let raw = value.as_bytes();
                let mut bearer =
                    header::HeaderValue::from_bytes(&[b"Bearer ".as_slice(), raw].concat())
                        .map_err(|_| Error::Denied)?;
                bearer.set_sensitive(true);
                request = request.header(header::AUTHORIZATION, bearer);
            }
        }
    }
    let response = timeout(TOTAL, request.send())
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(network)?;
    if target.local()
        && response.remote_addr()
            != target
                .local_port()
                .map(|port| SocketAddr::from(([127, 0, 0, 1], port)))
    {
        return Err(Error::Protocol);
    }
    if response.status() != reqwest::StatusCode::OK {
        return Err(Error::Http(response.status().as_u16()));
    }
    if has_compressed_encoding(response.headers())
        || response
            .headers()
            .get_all(header::CONTENT_TYPE)
            .iter()
            .count()
            != 1
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(Error::Protocol);
    }
    if response.content_length().is_some_and(|n| n > 2 * 1024 * 1024) {
        return Err(Error::TooLarge);
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if chunk.len() > 2 * 1024 * 1024 - bytes.len() {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    let list = discover_page(target, &bytes)?;
    let caps = listed_limits(target, &bytes, &list.ids);
    Ok((list, caps))
}
pub(crate) async fn discover_image_models(api_key: Option<&[u8]>) -> Result<Vec<String>, Error> {
    let client = client(Target::OpenRouter, TOTAL).await?;
    let mut request = client
        .get("https://openrouter.ai/api/v1/images/models")
        .header(header::ACCEPT, "application/json")
        .header(header::ACCEPT_ENCODING, "identity");
    if let Some(key) = api_key {
        if !(8..=4096).contains(&key.len()) || !key.iter().all(u8::is_ascii_graphic) {
            return Err(Error::Denied);
        }
        let mut bearer = header::HeaderValue::from_bytes(&[b"Bearer ".as_slice(), key].concat())
            .map_err(|_| Error::Denied)?;
        bearer.set_sensitive(true);
        request = request.header(header::AUTHORIZATION, bearer);
    }
    let response = timeout(TOTAL, request.send())
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(network)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(Error::Http(response.status().as_u16()));
    }
    if has_compressed_encoding(response.headers()) {
        return Err(Error::Protocol);
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if chunk.len() > 2 * 1024 * 1024 - bytes.len() {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| Error::Protocol)?;
    let rows = value.get("data").and_then(|v| v.as_array()).ok_or(Error::Protocol)?;
    let mut ids = Vec::new();
    for row in rows {
        let Some(id) = row.get("id").and_then(|v| v.as_str()) else { continue };
        if !model_id(id) {
            continue;
        }
        let image_output = row
            .get("architecture")
            .and_then(|a| a.get("output_modalities"))
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.iter().any(|m| m.as_str() == Some("image")));
        if image_output && !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    Ok(ids)
}

#[derive(Debug, Clone)]
pub(crate) struct GeneratedImage {
    pub media_type: String,
    pub b64_json: String,
    pub usage: Option<serde_json::Value>,
}

pub(crate) fn image_body(model:&str,prompt:&str,aspect_ratio:Option<&str>,resolution:Option<&str>,n:u8) -> Result<serde_json::Value,Error> {
    if !model_id(model)
        || prompt.trim().is_empty()
        || prompt.len() > 8 * 1024
        || !(1..=4).contains(&n)
    {
        return Err(Error::Denied);
    }
    if let Some(ratio) = aspect_ratio {
        if !matches!(
            ratio,
            "auto" | "1:1" | "16:9" | "9:16" | "4:3" | "3:4" | "3:2" | "2:3" | "4:5" | "5:4"
        ) {
            return Err(Error::Denied);
        }
    }
    if let Some(res) = resolution {
        if !matches!(res, "512" | "768" | "1K" | "1.5K" | "2K" | "2.5K" | "3.5K" | "4K") {
            return Err(Error::Denied);
        }
    }
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "response_format": "b64_json",
        "n": n,
    });
    if let Some(ratio) = aspect_ratio {
        body["aspect_ratio"] = json!(ratio);
    }
    if let Some(res) = resolution {
        body["resolution"] = json!(res);
    }
    Ok(body)
}

/// OpenRouter's dedicated image API. The caller owns consent, cost disclosure,
/// destination checks and readback; this function only performs one bounded
/// request and returns the inline image bytes.
pub(crate) async fn generate_image(
    api_key: &[u8],
    model: &str,
    prompt: &str,
    aspect_ratio: Option<&str>,
    resolution: Option<&str>,
    n: u8,
) -> Result<Vec<GeneratedImage>, Error> {
    if !(8..=4096).contains(&api_key.len()) || !api_key.iter().all(u8::is_ascii_graphic) {
        return Err(Error::Denied);
    }
    let body=image_body(model,prompt,aspect_ratio,resolution,n)?;
    let client=client(Target::OpenRouter,Duration::from_secs(300)).await?;
    let mut bearer = header::HeaderValue::from_bytes(&[b"Bearer ".as_slice(), api_key].concat())
        .map_err(|_| Error::Denied)?;
    bearer.set_sensitive(true);
    let response = timeout(
        Duration::from_secs(300),
        client
            .post("https://openrouter.ai/api/v1/images")
            .header(header::ACCEPT, "application/json")
            .header(header::ACCEPT_ENCODING, "identity")
            .header(header::AUTHORIZATION, bearer)
            .json(&body)
            .send(),
    )
    .await
    .map_err(|_| Error::Timeout)?
    .map_err(network)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(Error::Http(response.status().as_u16()));
    }
    if has_compressed_encoding(response.headers()) {
        return Err(Error::ProtocolStage("unexpected content encoding"));
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network)? {
        if chunk.len() > IMAGE_RESPONSE_BOUND - bytes.len() {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    decode_images(&bytes,n)
}

fn decode_images(bytes:&[u8],n:u8)->Result<Vec<GeneratedImage>,Error>{
    if bytes.len()>IMAGE_RESPONSE_BOUND {return Err(Error::TooLarge);}
    if !(1..=4).contains(&n) {return Err(Error::Denied);}
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| Error::ProtocolStage("invalid JSON"))?;
    let data = value.get("data").and_then(|v| v.as_array()).ok_or(Error::ProtocolStage("missing image data"))?;
    let mut out = Vec::new();
    if data.len()!=usize::from(n) {return Err(Error::ProtocolStage("unexpected image count"));}
    for item in data {
        let b64 = item
            .get("b64_json")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or(Error::ProtocolStage("missing inline image"))?;
        let media_type = item
            .get("media_type").or_else(||item.get("mime_type"))
            .map(|v|v.as_str().ok_or(Error::ProtocolStage("invalid media type")))
            .transpose()?.unwrap_or("image/unspecified");
        if !media_type.starts_with("image/") || b64.len() > 24 * 1024 * 1024 {
            return Err(Error::ProtocolStage("invalid media type or length"));
        }
        out.push(GeneratedImage {
            media_type: media_type.to_owned(),
            b64_json: b64.to_owned(),
            usage: value.get("usage").cloned(),
        });
    }
    if out.is_empty() {
        return Err(Error::ProtocolStage("empty result"));
    }
    Ok(out)
}

// Model metadata from an explicit list request only. No API key, transcript or
// account entitlement. Retain only unambiguous, positive, exact-ID fields.
pub(crate) type ModelCaps = (Option<u32>, Option<u32>);
fn listed_limits(target: Target, bytes: &[u8], ids: &[String]) -> Vec<(String, ModelCaps)> {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Vec::new();
    };
    let rows = match target {
        Target::OllamaLocal | Target::OllamaCloud => value.get("models").and_then(|v| v.as_array()),
        _ => value.get("data").and_then(|v| v.as_array()),
    };
    let Some(rows) = rows else {
        return Vec::new();
    };
    let positive = |v: Option<&serde_json::Value>| {
        v.and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n > 0)
    };
    let mut out = Vec::new();
    for row in rows {
        let id = row
            .get("id")
            .or_else(|| row.get("name"))
            .and_then(|v| v.as_str());
        let Some(id) = id else { continue };
        if !ids.iter().any(|known| known == id) {
            continue;
        }
        let context = positive(
            row.get("context_length")
                .or_else(|| row.get("max_context_length"))
                .or_else(|| row.get("max_input_tokens")),
        );
        let output = positive(
            row.get("max_output_tokens")
                .or_else(|| row.get("max_completion_tokens"))
                .or_else(|| {
                    row.get("top_provider")
                        .and_then(|p| p.get("max_completion_tokens"))
                })
                .or_else(|| {
                    row.get("default_parameters")
                        .and_then(|p| p.get("max_tokens"))
                }),
        );
        if context.is_some() || output.is_some() {
            out.push((id.to_owned(), (context, output)));
        }
    }
    out
}

#[derive(Debug)]
pub(crate) struct ModelList {
    pub(crate) ids: Vec<String>,
    pub(crate) declared_text: Vec<String>,
    pub(crate) provisioned: Vec<String>,
    pub(crate) declared_tools: Vec<String>,
    pub(crate) image_output: Vec<String>,
    pub(crate) partial: bool,
}

// OpenAI shutdown_date is a UTC calendar date, not a boolean. Reject invalid
// dates; a future retirement does not make the ID unavailable today.
fn future_date(date: &str, today: u64) -> bool {
    if date.len() != 10 {
        return false;
    }
    let [y, m, d] = match date.split('-').collect::<Vec<_>>().try_into() {
        Ok(parts) => parts,
        Err(_) => return false,
    };
    if (y.len(), m.len(), d.len()) != (4, 2, 2)
        || ![y, m, d]
            .iter()
            .all(|v| v.bytes().all(|c| c.is_ascii_digit()))
    {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<u64>(), m.parse::<usize>(), d.parse::<u64>()) else {
        return false;
    };
    if y < 1970 || !(1..=12).contains(&m) {
        return false;
    }
    let leaps = |n: u64| n / 4 - n / 100 + n / 400;
    let months = [
        31,
        28 + leaps(y) - leaps(y - 1),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    (1..=months[m - 1]).contains(&d)
        && 365 * (y - 1970) + leaps(y - 1) - leaps(1969) + months[..m - 1].iter().sum::<u64>() + d
            - 1
            > today
}

fn text_fields(row: &serde_json::Value) -> (bool, bool) {
    let side = |keys: [&str; 2]| {
        let mut present = false;
        for k in keys {
            if let Some(v) = row.get(k) {
                present = true;
                if !v.as_array().is_some_and(|a| {
                    a.iter()
                        .any(|x| x.as_str().is_some_and(|s| s.eq_ignore_ascii_case("text")))
                }) {
                    return (false, false);
                }
            }
        }
        (true, present)
    };
    let i = side(["inputModalities", "input_modalities"]);
    let o = side(["outputModalities", "output_modalities"]);
    (i.0 && o.0, i.1 && o.1)
}

// Negative hints only. No ID, prefix or listing authenticates chat access.
fn listed_candidate(t: Target, id: &str, row: &serde_json::Value) -> bool {
    let has = |v: &serde_json::Value, value: &str| {
        v.as_array()
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some(value)))
    };
    match t {
        // Hosted tags are candidates, not proof of access. Never infer a route from a suffix.
        Target::OllamaCloud => {
            text_fields(row).0
                && !id.to_ascii_lowercase().contains("embed")
                && row.get("model").is_none_or(|v| v.as_str() == Some(id))
        }
        Target::OpenRouter => {
            has(&row["architecture"]["input_modalities"], "text")
                && has(&row["architecture"]["output_modalities"], "text")
                && has(&row["supported_parameters"], "max_tokens")
                && has(&row["supported_parameters"], "tools")
                && row
                    .get("endpoints")
                    .is_none_or(|v| has(v, "/api/v1/chat/completions"))
        }
        // Inspection only. Tags do not prove chat support or local execution.
        Target::OllamaLocal => {
            local_model(id)
                && row["remote_model"].is_null()
                && row["remote_host"].is_null()
                && !id.to_ascii_lowercase().contains("embed")
        }
        Target::Sarvam => row["type"].as_str() == Some("chat"),
        _ => true, // old reader paths, not choices in the new UI
    }
}
#[cfg(test)]
fn discover_ids(target: Target, bytes: &[u8]) -> Result<Vec<String>, Error> {
    Ok(discover_page(target, bytes)?.ids)
}
fn discover_page(target: Target, bytes: &[u8]) -> Result<ModelList, Error> {
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|_| Error::Protocol)?;
    if target == Target::OllamaCloud && !value["error"].is_null() {
        return Err(Error::Protocol);
    }
    let rows = match target {
        Target::OllamaLocal | Target::OllamaCloud => value.get("models").and_then(|x| x.as_array()),
        Target::LmStudioLocal => value.get("data").and_then(|x| x.as_array()),
        _ => value.get("data").and_then(|x| x.as_array()),
    }
    .ok_or(Error::Protocol)?;
    if rows.len() > 1000 {
        return Err(Error::TooLarge);
    }
    let mut ids = Vec::new();
    let mut declared = std::collections::BTreeSet::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut duplicates = std::collections::BTreeSet::new();
    for row in rows {
        let key = if matches!(target, Target::OllamaLocal | Target::OllamaCloud) {
            "name"
        } else {
            "id"
        };
        // /api/tags uses models[].name and/or model, not the /v1/models data[].id schema.
        let field = if target == Target::OllamaCloud && row.get("name").is_none() {
            "model"
        } else {
            key
        };
        let Some(name) = row[field].as_str() else {
            continue;
        };
        let id = name;
        if !model_id(id) {
            continue;
        }
        if !seen.insert(id) {
            duplicates.insert(id);
            continue;
        }
        if listed_candidate(target, id, row) {
            if target == Target::OpenRouter {
                declared.insert(id);
            }
            ids.push(id.to_owned());
        }
    }
    ids.retain(|id| !duplicates.contains(id.as_str()));
    ids.sort();
    let bound = 500;
    let partial = ids.len() > bound
        || ["nextPageToken", "next_page_token"]
            .iter()
            .any(|k| value[*k].as_str().is_some_and(|s| !s.is_empty()))
        || value["has_more"] == true;
    ids.truncate(bound);
    let declared_text = ids
        .iter()
        .filter(|id| declared.contains(id.as_str()))
        .cloned()
        .collect();
    // Keep evidence bound to the exact, unique ID in this response. These
    // hints inform the picker only. They never grant access or tool permission.
    let listed = |check: fn(&serde_json::Value) -> bool| {
        rows.iter().filter(|row| check(row)).filter_map(|row| {
            let name = match target {
                Target::OllamaCloud | Target::OllamaLocal => row.get("name").or_else(||row.get("model")),
                _ => row.get("id"),
            }?.as_str()?;
            ids.binary_search_by(|id|id.as_str().cmp(name)).ok().map(|i|ids[i].clone())
        }).collect::<Vec<_>>()
    };
    let provisioned = listed(|r| r["access"] == "provisioned");
    let declared_tools = listed(|r| ["supported_parameters", "capabilities"].iter().any(|k|
        r[*k].as_array().is_some_and(|a| a.iter().any(|s| s=="tools"))));
    let image_output = listed(|r| r["architecture"]["output_modalities"].as_array()
        .is_some_and(|a| a.iter().any(|s| s=="image")));
    Ok(ModelList {
        ids,
        declared_text,
        provisioned,
        declared_tools,
        image_output,
        partial,
    })
}
fn network(e: reqwest::Error) -> Error {
    if e.is_timeout() {
        Error::Timeout
    } else {
        Error::Network
    }
}

/// Sender drop also cancels. Cancellation/timeout cannot guarantee remote
/// rollback: reconcile ambiguous spend, never automatically replay.
/// Only a trusted backend can supply a provider-bound sensitive bearer header.
/// Only the backend Vault reservation can bind a key. Never accept it via IPC.
pub(crate) trait VaultBinding: Sync {
    fn credential(&self, target: Target) -> Result<header::HeaderValue, Error>;
}

pub(crate) async fn send(
    r: Prepared,
    c: Consent,
    lease: Option<&dyn IsolationLease>,
    vault: Option<&dyn VaultBinding>,
    cancel: oneshot::Receiver<()>,
) -> Result<Reply, Error> {
    send_decoded(r, c, lease, vault, cancel, || Ok(()), decode_text_response).await
}

// Keep decoding inside the same cancellation/deadline/lease dominance as text.
// Neither call path can hand raw provider bytes back to a generic consumer.
async fn send_decoded<T>(
    mut r: Prepared,
    c: Consent,
    lease: Option<&dyn IsolationLease>,
    vault: Option<&dyn VaultBinding>,
    cancel: oneshot::Receiver<()>,
    before_post: impl FnOnce() -> Result<(), Error>,
    decode: impl FnOnce(&Prepared, &[u8]) -> Result<T, Error>,
) -> Result<T, Error> {
    send_decoded_ref(&mut r, c, lease, vault, cancel, before_post, decode).await
}

// Test-only observation at the real transport entry; no production tracing.
#[cfg(test)]
thread_local! {
    static PREPARED_SEEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Typed rounds retain ownership of the same heap-allocated Prepared that the
// authority inspected. The ordinary owned path above remains unchanged.
pub(crate) async fn send_decoded_ref<T>(
    r: &mut Prepared,
    c: Consent,
    lease: Option<&dyn IsolationLease>,
    vault: Option<&dyn VaultBinding>,
    mut cancel: oneshot::Receiver<()>,
    before_post: impl FnOnce() -> Result<(), Error>,
    decode: impl FnOnce(&Prepared, &[u8]) -> Result<T, Error>,
) -> Result<T, Error> {
    #[cfg(test)]
    PREPARED_SEEN.with(|seen| seen.set(r as *const Prepared as usize));
    c.check(r)?;
    let _slot = SLOTS.try_acquire().map_err(|_| Error::Busy)?;
    let total = inference_timeout(r.target);
    let prepare = async {
        isolation(r, &c, lease)?;
        if (r.target.local() && vault.is_some()) || (!r.target.local() && vault.is_none()) {
            return Err(Error::Denied);
        }
        let client = client(r.target, total).await?;
        isolation(r, &c, lease)?;
        c.check(r)?;
        let mut post = client.post(r.target.endpoint());
        if let Some(binding) = vault {
            let mut authorization = binding.credential(r.target)?;
            let raw = authorization.as_bytes();
            if raw.is_empty() || raw.len() > 8192 || !raw.iter().all(u8::is_ascii_graphic) {
                return Err(Error::Denied);
            }
            let mut bearer = if r.target == Target::OllamaCloud
                || r.target == Target::Sarvam
            {
                None
            } else {
                Some(
                    header::HeaderValue::from_bytes(&[b"Bearer ".as_slice(), raw].concat())
                        .map_err(|_| Error::Denied)?,
                )
            };
            authorization.set_sensitive(true);
            if r.target == Target::OllamaCloud {
                post = hosted_auth(post, authorization.as_bytes())?;
            } else if r.target == Target::Sarvam {
                post = post.header("api-subscription-key", authorization);
            } else {
                let mut bearer = bearer.take().ok_or(Error::Denied)?;
                bearer.set_sensitive(true);
                post = post.header(header::AUTHORIZATION, bearer);
            }
        }
        Ok(post
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, media_type(r.target))
            .header(header::ACCEPT_ENCODING, "identity"))
    };
    let post = tokio::select! {
        biased;
        _ = &mut cancel => return Err(Error::Cancelled),
        _ = tokio::time::sleep_until(c.deadline) => return Err(Error::Timeout),
        result = prepare => result?,
    };
    let deadline = response_deadline(r, &c)?;
    let work = async {
        // Recheck at first poll, after credential lookup and cancellation arbitration.
        c.check(r)?;
        before_post()?;
        let response = post
            .body(std::mem::take(&mut r.body))
            .send()
            .await
            .map_err(network)?;
        if r.target.local()
            && r.target.local_port().is_some_and(|port| {
                response.remote_addr() != Some(SocketAddr::from(([127, 0, 0, 1], port)))
            })
        {
            return Err(Error::Protocol);
        }
        let bytes = receive_bounded_body(response, r.target).await?;
        let reply = decode(r, &bytes)?;
        // A revoked lease cannot authorize release of the completed text.
        isolation(r, &c, lease)?;
        Ok(reply)
    };
    bounded(work, cancel, deadline).await
}
fn response_deadline(r: &Prepared, c: &Consent) -> Result<Instant, Error> {
    c.check(r)?;
    let end = Instant::now() + inference_timeout(r.target);
    Ok(if r.target.local() {
        end.min(c.deadline)
    } else {
        end
    })
}
async fn bounded<T>(
    work: impl std::future::Future<Output = Result<T, Error>>,
    mut cancel: oneshot::Receiver<()>,
    deadline: Instant,
) -> Result<T, Error> {
    tokio::select! {
        biased;
        _ = &mut cancel => Err(Error::Cancelled),
        _ = tokio::time::sleep_until(deadline) => Err(Error::Timeout),
        result = work => match cancel.try_recv() {
            Err(oneshot::error::TryRecvError::Empty) if Instant::now() < deadline => result,
            Err(oneshot::error::TryRecvError::Empty) => Err(Error::Timeout),
            _ => Err(Error::Cancelled),
        }
    }
}
fn has_compressed_encoding(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get_all(reqwest::header::CONTENT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| {
            let value = value.trim();
            !value.is_empty() && !value.eq_ignore_ascii_case("identity")
        })
}

fn media_type(target: Target) -> &'static str {
    match target {
        Target::OllamaLocal => "application/x-ndjson",
        _ => "application/json",
    }
}
#[cfg(test)]
async fn receive(res: reqwest::Response, request: &Prepared) -> Result<Reply, Error> {
    let bytes = receive_bounded_body(res, request.target).await?;
    decode_text_response(request, &bytes)
}

// HTTP framing only. The caller must select a protocol-specific decoder
// inside the existing cancellation/deadline and lease checks. No unparsed
// body is returned from the public text send path.
async fn receive_bounded_body(mut res: reqwest::Response, target: Target) -> Result<Vec<u8>, Error> {
    if res.status() != reqwest::StatusCode::OK {
        return Err(Error::Http(res.status().as_u16()));
    }
    let h = res.headers();
    if has_compressed_encoding(h)
        || h.get_all(header::CONTENT_TYPE).iter().count() != 1
        || !h
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(media_type(target)))
    {
        return Err(if target.local() {
            Error::Protocol
        } else {
            Error::ProtocolStage("response_headers")
        });
    }
    let bound = target.response_bound();
    if res.content_length().is_some_and(|n| n > bound as u64) {
        return Err(Error::TooLarge);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(network)? {
        if chunk.len() > bound - bytes.len() {
            return Err(Error::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn decode_text_response(request: &Prepared, bytes: &[u8]) -> Result<Reply, Error> {
    if request.target == Target::OllamaLocal {
        // Ollama emits newline-terminated JSON records. Buffer within RESPONSE
        // until EOF: a late error or extra frame invalidates the entire answer.
        if !bytes.ends_with(b"\n") {
            return Err(Error::Protocol);
        }
        decode_local(bytes, Some(request))
    } else {
        let reply = decode(request.target, bytes).map_err(|error| {
            if error == Error::Protocol {
                Error::ProtocolStage(cloud_body_stage(bytes))
            } else {
                error
            }
        })?;
        // A compatible JSON envelope is not evidence of an exact model.
        // Never normalize aliases, version suffixes or provider prefixes.
        if !model_matches(&request.model, &reply.reported_model) {
            return Err(Error::ProtocolStage("response_model"));
        }
        Ok(reply)
    }
}

// Diagnostics retain only a fixed category, never the provider body, field
// contents, credentials, or reasoning text. The strict decoder remains the
// authority for whether a response can be used.
fn cloud_body_stage(bytes: &[u8]) -> &'static str {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return "response_json";
    };
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return "provider_error_envelope";
    }
    let Some(choices) = value.get("choices").and_then(|choices| choices.as_array()) else {
        return "response_choices";
    };
    if choices.len() != 1 {
        return "response_choices";
    }
    let choice = &choices[0];
    // OpenRouter also permits an error on an individual choice. Do not
    // surface the upstream payload, even if a text message accompanies it.
    if choice.get("error").is_some_and(|error| !error.is_null()) {
        return "provider_error_envelope";
    }
    let Some(message) = choice.get("message").and_then(|m| m.as_object()) else {
        return "response_message";
    };
    if message
        .get("tool_calls")
        .is_some_and(|calls| !calls.is_null())
    {
        return "response_tool_calls";
    }
    // Shape only: do not reveal answer text, refusal text, internal reasoning,
    // unknown member names or payload fragments in IPC, logs or receipts.
    let refusal = message
        .get("refusal")
        .and_then(|r| r.as_str())
        .is_some_and(|r| !r.trim().is_empty());
    match message.get("content") {
        None if refusal => {}
        None => return "response_content_missing",
        Some(serde_json::Value::Null) if refusal => {}
        Some(serde_json::Value::Null) => return "response_content_null",
        Some(serde_json::Value::String(s)) if s.trim().is_empty() && refusal => {}
        Some(serde_json::Value::String(s)) if s.trim().is_empty() => {
            return "response_content_blank"
        }
        Some(serde_json::Value::String(s)) if s.contains('\0') => return "response_content_nul",
        Some(serde_json::Value::String(_)) => {}
        Some(serde_json::Value::Array(_)) => return "response_content_array",
        Some(serde_json::Value::Object(_)) => return "response_content_object",
        Some(_) => return "response_content_scalar",
    }
    if !choice
        .get("finish_reason")
        .and_then(|finish| finish.as_str())
        .is_some_and(|finish| matches!(finish, "stop" | "length") || (finish == "content_filter" && refusal))
    {
        return "response_finish";
    }
    if message.keys().any(|field| {
        !matches!(
            field.as_str(),
            "role"
                | "content"
                | "refusal"
                | "tool_calls"
                | "function_call"
                | "audio"
                | "annotations"
                | "thinking"
                | "reasoning"
                | "reasoning_content"
                | "reasoning_details"
        )
    }) {
        return "response_message_fields";
    }
    "response_schema"
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Finish {
    Stop,
    Length,
}
pub(crate) struct Reply {
    pub(crate) target: Target,
    pub(crate) reported_model: String,
    pub(crate) text: String,
    pub(crate) finish: Finish,
    pub(crate) input_tokens: Option<u64>,
    pub(crate) output_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct Message {
    role: String,
    // Distinguish a missing/null content field from an explicit empty string.
    // A valid completion receipt may carry no usable answer; that is not the
    // same as a malformed response.
    content: Option<Option<String>>,
    #[serde(default)]
    refusal: Option<String>,
    #[serde(default)]
    tool_calls: (),
    #[serde(default)]
    function_call: (),
    #[serde(default)]
    audio: (),
    #[serde(default)]
    annotations: Option<serde_json::Value>,
    // Provider reasoning metadata is discarded; it is never surfaced as an
    // answer or written into the task ledger.
    #[serde(default)]
    thinking: Option<serde_json::Value>,
    #[serde(default)]
    reasoning: Option<serde_json::Value>,
    #[serde(default)]
    reasoning_content: Option<serde_json::Value>,
    #[serde(default)]
    reasoning_details: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct Choice {
    message: Message,
    finish_reason: String,
    index: u32,
    // A non-null choice-level error invalidates the whole completion. The
    // unit type accepts only null or absence, never provider error contents.
    #[serde(default)]
    error: (),
}
#[derive(Deserialize, Default)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct Compatible {
    model: String,
    choices: [Choice; 1],
    usage: Option<Usage>,
    #[serde(default)]
    error: (),
}
// Deliberately separate from the cloud schema: no tools, thinking, images,
// remote-model metadata, error field, or extensions even in intermediate frames.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalMessage {
    role: String,
    content: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    model: String,
    message: LocalMessage,
    done: bool,
    done_reason: Option<String>,
    prompt_eval_count: Option<u64>,
    eval_count: Option<u64>,
    created_at: Option<String>,
    total_duration: Option<u64>,
    load_duration: Option<u64>,
    prompt_eval_duration: Option<u64>,
    eval_duration: Option<u64>,
}

// The live path always supplies its exact request. Standalone decoding is
// also used by fixtures, including single JSON completion records.
fn decode_local(bytes: &[u8], request: Option<&Prepared>) -> Result<Reply, Error> {
    if bytes.len() > RESPONSE {
        return Err(Error::TooLarge);
    }
    let mut text = String::new();
    let mut model = None;
    let mut terminal = None;
    let limit = request.map_or(4096, |r| r.limit);
    for line in bytes
        .strip_suffix(b"\n")
        .unwrap_or(bytes)
        .split(|b| *b == b'\n')
    {
        if terminal.is_some() {
            return Err(Error::Protocol);
        }
        let frame: Local = serde_json::from_slice(line).map_err(|_| Error::Protocol)?;
        if !local_model(&frame.model)
            || request.is_some_and(|r| r.model != frame.model)
            || model.as_ref().is_some_and(|m| m != &frame.model)
            || frame.message.role != "assistant"
            || frame.message.content.contains('\0')
        {
            return Err(Error::Protocol);
        }
        model.get_or_insert(frame.model);
        if frame.message.content.len() > OUTPUT - text.len() {
            return Err(Error::TooLarge);
        }
        text.push_str(&frame.message.content);
        // Frames are not tokens. Accept one authoritative pair of counters
        // only on the final frame, which may itself carry text.
        if frame.done {
            let finish = match frame.done_reason.as_deref() {
                Some("stop") => Finish::Stop,
                Some("length") => Finish::Length,
                _ => return Err(Error::Protocol),
            };
            let (input, output) = frame
                .prompt_eval_count
                .zip(frame.eval_count)
                .ok_or(Error::Protocol)?;
            if input == 0 || input > u64::from(u32::MAX) || output == 0 || output > u64::from(limit)
            {
                return Err(Error::Protocol);
            }
            terminal = Some((finish, input, output));
        } else if frame.done_reason.is_some()
            || frame.prompt_eval_count.is_some()
            || frame.eval_count.is_some()
        {
            return Err(Error::Protocol);
        }
    }
    let (finish, input, output) = terminal.ok_or(Error::Protocol)?;
    if text.trim().is_empty() {
        return Err(Error::Protocol);
    }
    Ok(Reply {
        target: Target::OllamaLocal,
        reported_model: model.ok_or(Error::Protocol)?,
        text,
        finish,
        input_tokens: Some(input),
        output_tokens: Some(output),
    })
}
pub(crate) fn decode(target: Target, bytes: &[u8]) -> Result<Reply, Error> {
    if bytes.len() > target.response_bound() {
        return Err(Error::TooLarge);
    }
    let (reported_model, msg, reason, input_tokens, output_tokens) = match target {
        Target::OllamaLocal => return decode_local(bytes, None),
        _ => {
            let x: Compatible = serde_json::from_slice(bytes).map_err(|_| Error::Protocol)?;
            let [ch] = x.choices;
            if ch.index != 0 {
                return Err(Error::Protocol);
            }
            let u = x.usage.unwrap_or_default();
            (
                x.model,
                ch.message,
                ch.finish_reason,
                u.prompt_tokens,
                u.completion_tokens,
            )
        }
    };
    let refusal = msg.refusal.filter(|r| !r.trim().is_empty());
    let content = match msg.content {
        Some(Some(content)) if !content.trim().is_empty() => content,
        Some(Some(content)) if content.trim().is_empty() => {
            refusal.clone().unwrap_or_default()
        }
        Some(Some(content)) => content,
        Some(None) | None => refusal.clone().ok_or(Error::Protocol)?,
    };
    if content.len() > target.text_bound() {
        return Err(Error::TooLarge);
    }
    if !model_id(&reported_model)
        || msg.role != "assistant"
        || content.contains('\0')
    {
        return Err(Error::Protocol);
    }
    let finish = match reason.as_str() {
        "stop" => Finish::Stop,
        "length" => Finish::Length,
        "content_filter" if refusal.is_some() => Finish::Stop,
        _ => return Err(Error::Protocol),
    };
    Ok(Reply {
        target,
        reported_model,
        text: content,
        finish,
        input_tokens,
        output_tokens,
    })
}


#[cfg(test)]
mod tests {
    use super::*;
    use Target::*;
    const OK: &str = r#"{"model":"example","choices":[{"index":0,"message":{"role":"assistant","content":"hello","refusal":null,"annotations":[]},"finish_reason":"stop"}]}"#;
    fn request(t: Target) -> Prepared {
        Prepared::new(t, "example", "hello", 32).unwrap()
    }
    fn grant(r: &Prepared) -> Consent {
        Consent {
            target: r.target(),
            authorized_body: r.payload().into(),
            deadline: Instant::now() + TOTAL,
        }
    }
    #[test]
    fn ollama_cloud_fixed_routes_and_bearer_no_io() {
        assert!(!OllamaCloud.local() && OllamaCloud.local_port().is_none());
        assert_eq!(
            OllamaCloud.endpoint(),
            "https://ollama.com/v1/chat/completions"
        );
        assert_eq!(OllamaCloud.models_endpoint(), "https://ollama.com/api/tags");
        assert_eq!(OllamaLocal.endpoint(), "http://127.0.0.1:11434/api/chat");
        assert_eq!(
            OllamaLocal.models_endpoint(),
            "http://127.0.0.1:11434/api/tags"
        );
        let client = builder(TOTAL).build().unwrap();
        for req in [
            client.get(OllamaCloud.models_endpoint()),
            client.post(OllamaCloud.endpoint()),
        ] {
            let synthetic = [b'X'; 16];
            let req = hosted_auth(req, &synthetic).unwrap().build().unwrap(); // no send
            let hdr = &req.headers()[header::AUTHORIZATION];
            assert!(
                hdr.is_sensitive()
                    && hdr.as_bytes().strip_prefix(b"Bearer ") == Some(&synthetic[..])
            );
            assert_eq!(req.url().host_str(), Some("ollama.com"));
        }
        assert!(grant(&request(OllamaLocal))
            .check(&request(OllamaCloud))
            .is_err());
        assert!(grant(&request(OllamaCloud))
            .check(&request(OllamaLocal))
            .is_err());
    }
    #[test]
    fn ollama_cloud_tags_usage_and_errors() {
        let data=br#"{"models":[
            {"name":"example:cloud","model":"example:cloud","size":0,"details":{"family":"fixture"}},
            {"name":"a/b:7b"},{"model":"hosted:32b"},{"name":"embed-small"},{"name":"wrong","model":"different"},
            {"name":"duplicate"},{"model":"duplicate"},{"name":"bad id"},{"name":"image","output_modalities":["image"]}]}"#;
        assert_eq!(
            discover_ids(OllamaCloud, data).unwrap(),
            vec!["a/b:7b", "example:cloud", "hosted:32b"]
        );
        assert!(!discover_ids(OllamaLocal, data)
            .unwrap()
            .iter()
            .any(|m| m == "example:cloud"));
        assert!(
            listed_limits(OllamaCloud, data, &discover_ids(OllamaCloud, data).unwrap()).is_empty()
        );
        assert!(discover_ids(OllamaCloud, br#"{"data":[{"id":"wrong-schema"}]}"#).is_err());
        assert!(discover_ids(OllamaCloud, br#"{"error":"denied","models":[]}"#).is_err());
        assert!(decode(OllamaCloud, br#"{"error":"denied"}"#).is_err());
        let missing = decode(OllamaCloud, OK.as_bytes()).unwrap();
        assert_eq!((missing.input_tokens, missing.output_tokens), (None, None));
        let mut response: serde_json::Value = serde_json::from_str(OK).unwrap();
        response["usage"] = json!({"prompt_tokens":13,"completion_tokens":4});
        let reply = decode(OllamaCloud, &serde_json::to_vec(&response).unwrap()).unwrap();
        assert_eq!(
            (reply.input_tokens, reply.output_tokens),
            (Some(13), Some(4))
        );
        assert!(decode(OllamaLocal, &serde_json::to_vec(&response).unwrap()).is_err());
    }
    #[test]
    fn quota_free_provider_defaults_never_encode_zero_or_use_local_limits() {
        for target in [OpenRouter, Sarvam, OpenRouter, OllamaCloud] {
            let r = Prepared::direct(target, "fixture", &"x".repeat(CLOUD_INPUT), 0).unwrap();
            let j: serde_json::Value = serde_json::from_slice(r.payload()).unwrap();
            assert!(j.get("max_tokens").is_none() && j.get("max_completion_tokens").is_none());
            assert!(Prepared::direct(target, "fixture", &"x".repeat(CLOUD_INPUT + 1), 0).is_err());
            let custom = Prepared::direct(target, "fixture", "hello", 50000).unwrap();
            let body: serde_json::Value = serde_json::from_slice(custom.payload()).unwrap();
            assert_eq!(body["max_tokens"], 50000);
            assert!(Prepared::new(target, "fixture", "hello", 0).is_err());
        }
        assert!(Prepared::direct(OllamaLocal, "fixture", "hello", 0).is_err());
    }
    #[test]
    fn fixed_text_contracts() {
        for (t, path) in [
            (OpenRouter, "/max_tokens"),
            (Sarvam, "/max_tokens"),
            (OllamaCloud, "/max_tokens"),
            (OllamaLocal, "/options/num_predict"),
        ] {
            let r = request(t);
            let v: serde_json::Value = serde_json::from_slice(r.payload()).unwrap();
            assert_eq!(v.pointer(path), Some(&json!(32)));
            assert_eq!(v["stream"], t == OllamaLocal);
            if t == OllamaLocal {
                assert_eq!(v["think"], false);
            }
            assert_eq!(v["messages"], json!([{"role":"user","content":"hello"}]));
            assert!(v.get("tools").is_none());
            if t == OpenRouter {
                assert!(v.get("store").is_none())
            }
        }
    }
    #[test]
    fn sarvam_reasoning_effort_policy_is_model_specific() {
        for (model, expected) in [
            ("sarvam-105b", Some(serde_json::Value::Null)),
            ("deepseekv4.1-flash-1017", Some(json!("none"))),
            ("deepseekv4.1-flash-1214", Some(json!("none"))),
            ("deepseekv4-pro", None),
            ("qwen38-27b", Some(json!("none"))),
            ("glm5.3", Some(json!("low"))),
            ("glm5.3-flash", Some(json!("low"))),
            ("kimi-k3.1-pro", Some(json!("low"))),
            ("gemma4", None),
            ("sarvam-105b-conversations", None),
        ] {
            let p = Prepared::new(Sarvam, model, "hello", 32).unwrap();
            let v: serde_json::Value = serde_json::from_slice(p.payload()).unwrap();
            assert_eq!(v.get("reasoning_effort"), expected.as_ref(), "{model}");
        }
    }
    #[test]
    fn direct_cloud_bounds_are_not_local_bounds() {
        let raw = "Ã©".repeat(20000);
        for t in [
            OpenRouter,
            Sarvam,
            Mistral,
            Groq,
            OpenRouter,
            Mistral,
            OllamaCloud,
        ] {
            let p = Prepared::new(t, "fixture", &raw, 12000).unwrap();
            let j: serde_json::Value = serde_json::from_slice(p.payload()).unwrap();
            assert_eq!(j["max_tokens"], 12000);
            assert_eq!(j["messages"], json!([{"role":"user","content":raw}]));
            assert_eq!(p.input_bytes(), raw.len());
            assert!(Prepared::new(t, "fixture", "x", CLOUD_TOKENS).is_ok());
        }
        let large = OK.replace("hello", &"a".repeat(OUTPUT + 1));
        assert!(decode(OpenRouter, large.as_bytes()).is_ok());
        assert!(decode(LmStudioLocal, large.as_bytes()).is_err());
    }
    #[test]
    fn input_bounds() {
        for id in ["bad/path", "m:cloud", "m-CLOUD", "", "../x"] {
            assert!(Prepared::new(OllamaLocal, id, "hello", 1).is_err())
        }
        for target in [OllamaLocal, LmStudioLocal] {
            assert!(Prepared::new(target, "x", "hello", 4097).is_err());
            assert!(Prepared::new(target, "x", &"x".repeat(INPUT + 1), 1).is_err());
        }
        assert!(Prepared::new(OpenRouter, "x", "hello", CLOUD_TOKENS + 1).is_err());
        assert!(Prepared::new(Sarvam, "x", &"x".repeat(CLOUD_INPUT + 1), 1).is_err());
        assert!(matches!(
            Prepared::new(Sarvam, "x", &"\u{1}".repeat(CLOUD_INPUT), 1),
            Err(Error::TooLarge)
        ));
    }
    #[test]
    fn exact_model_metadata_is_not_an_entitlement() {
        let ids = vec!["alpha".to_owned()];
        let sarvam = br#"{"data":[{"id":"alpha","type":"chat","context_length":8000}]}"#;
        assert_eq!(
            listed_limits(Sarvam, sarvam, &ids),
            vec![("alpha".to_owned(), (Some(8000), None))]
        );
        let openrouter = br#"{"data":[{"id":"alpha","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"]}]}"#;
        assert!(listed_limits(OpenRouter, openrouter, &ids).is_empty());
        let mistral = br#"{"data":[{"id":"alpha","max_input_tokens":null,"max_tokens":900}]}"#;
        assert!(listed_limits(Mistral, mistral, &ids).is_empty());
    }
    #[test]
    fn model_discovery_parses_supported_provider_shapes_and_filters_unsafe_ids() {
        for (target, payload, expected) in [
            (OpenRouter, br#"{"data":[{"id":"gpt-4.1-mini","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"]},{"id":"../bad"}]}"#.as_slice(), vec!["gpt-4.1-mini"]),
            (Mistral, br#"{"data":[{"id":"claude-3-7-sonnet-latest"}]}"#.as_slice(), vec!["claude-3-7-sonnet-latest"]),
            (Sarvam, br#"{"data":[{"id":"sarvam-105b","type":"chat"},{"id":"embed-test","type":"embedding"}]}"#.as_slice(), vec!["sarvam-105b"]),
            (Groq, br#"{"data":[{"id":"llama-3.3-70b-versatile"}]}"#.as_slice(), vec!["llama-3.3-70b-versatile"]),
            (OpenRouter, br#"{"data":[{"id":"meta-llama/llama-3.3-70b-instruct:free","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"]}]}"#.as_slice(), vec!["meta-llama/llama-3.3-70b-instruct:free"]),
            (Mistral, br#"{"data":[{"id":"mistral-small-latest"}]}"#.as_slice(), vec!["mistral-small-latest"]),
            (OllamaLocal, br#"{"models":[{"name":"qwen2.5:14b"}]}"#.as_slice(), vec!["qwen2.5:14b"]),
            (LmStudioLocal, br#"{"data":[{"id":"local/model-Q4_K_M"}]}"#.as_slice(), vec!["local/model-Q4_K_M"]),
        ] {
            assert_eq!(discover_ids(target, payload).unwrap(), expected, "{target:?}");
        }
        let list = br#"{"data":[{"id":"sarvam-105b","type":"chat"},{"id":"embed-test","type":"embedding"},{"id":"glm5.3","type":"chat"}]}"#;
        assert_eq!(
            discover_ids(Sarvam, list).unwrap(),
            vec!["glm5.3", "sarvam-105b"]
        );
        assert_eq!(
            discover_ids(OpenRouter, br#"{"unexpected":[]}"#),
            Err(Error::Protocol)
        );
    }

    #[test]
    fn d17_discovery_does_not_infer_text_from_an_id_alone() {
        assert_eq!(discover_ids(OpenRouter, br#"{"data":[{"id":"text-embedding-3-small"},{"id":"whisper-1"},{"id":"gpt-image-1"},{"id":"gpt-unknown"},{"id":"gpt-4.1","shutdown_date":"2025-01-01"},{"id":"gpt-4.1-mini","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"]}]}"#).unwrap(), vec!["gpt-4.1-mini"]);
        assert!(discover_ids(Sarvam,br#"{"data":[{"id":"embed-test","type":"embedding"},{"id":"decision-test","type":"decision"}]}"#).unwrap().is_empty());
        assert!(discover_ids(OpenRouter,br#"{"data":[{"id":"x/image","architecture":{"input_modalities":["text"],"output_modalities":["image"]},"supported_parameters":["max_tokens","tools"]},{"id":"x/unknown"}]}"#).unwrap().is_empty());
        assert_eq!(discover_ids(OllamaLocal,br#"{"models":[{"name":"x:cloud"},{"name":"x","remote_host":"remote"},{"name":"nomic-embed-text"},{"name":"org/tag"},{"name":"local:7b"}]}"#).unwrap(),vec!["local:7b"]);
        assert!(
            discover_ids(OpenRouter, br#"{"data":[{"id":"gpt-4.1"},{"id":"gpt-4.1"}]}"#)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            OllamaLocal.models_endpoint(),
            "http://127.0.0.1:11434/api/tags"
        );
        assert!(OpenRouter
            .models_endpoint()
            .contains("output_modalities=text&endpoints=%2Fapi%2Fv1%2Fchat%2Fcompletions"));
    }
    #[test]
    fn dynamic_candidates_distinguish_evidence() {
        let o=discover_page(OpenRouter,br#"{"data":[{"id":"next-id","owned_by":"fixture","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"]},{"id":"scheduled","shutdown_date":"2999-01-01","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"]},{"id":"gpt-realtime"},{"id":"gpt-audio"},{"id":"other","outputModalities":["IMAGE"]}]}"#).unwrap();
        assert_eq!(o.ids, vec!["next-id", "scheduled"]);
        assert_eq!(o.declared_text, vec!["next-id", "scheduled"]);
        assert!(!future_date("1970-01-01", 0));
        assert!(future_date("1970-01-02", 0));
        assert!(!future_date("2025-02-29", 0));
        assert!(future_date("2024-02-29", 0));
        let g=br#"{"nextPageToken":"opaque","data":[
          {"id":"future","type":"chat"},
          {"id":"mixed","type":"chat"},
          {"id":"bad","type":"embedding"},
          {"id":"dup","type":"chat"},
          {"id":"dup","type":"embedding"},
          {"id":"test-tts","type":"chat"}]}"#;
        let page = discover_page(Sarvam, g).unwrap();
        assert!(page.partial);
        assert_eq!(page.ids, vec!["future", "mixed", "test-tts"]);
        assert!(page.declared_text.is_empty());
        assert!(listed_limits(Sarvam, g, &page.ids).is_empty());
        let r=br#"{"data":[{"id":"future/x","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"],"endpoints":["/api/v1/responses"]}]}"#;
        assert!(discover_ids(OpenRouter, r).unwrap().is_empty());
    }
    #[test]
    fn dynamic_sarvam_page_keeps_all_within_bounds() {
        let rows:Vec<_>=(0..1000).map(|i|json!({"id":format!("m{i}"),"type":"chat"})).collect();
        let page = discover_page(
            Sarvam,
            &serde_json::to_vec(&json!({"data":rows})).unwrap(),
        )
        .unwrap();
        assert_eq!(page.ids.len(), 500);
        assert!(page.partial);
        assert_eq!(Sarvam.models_endpoint(), "https://api.sarvam.ai/v2/models");
        let oversized = json!({"data":vec![json!({});1001]});
        assert!(matches!(
            discover_page(Sarvam, &serde_json::to_vec(&oversized).unwrap()),
            Err(Error::TooLarge)
        ));
        let many = json!({"data":(0..501).map(|n|json!({"id":format!("future-{n}"),"architecture":{"input_modalities":["text"],"output_modalities":["text"]},"supported_parameters":["max_tokens","tools"]})).collect::<Vec<_>>()});
        let o = discover_page(OpenRouter, &serde_json::to_vec(&many).unwrap()).unwrap();
        assert!(o.partial && o.ids.len() == 500 && o.declared_text.len() == 500);
    }
    #[test]
    fn openrouter_text_response_discards_reasoning_and_preserves_usage() {
        let bytes = br#"{"id":"gen-1","object":"chat.completion","created":1,"model":"google/gemini-3.5-flash-lite","provider":"Google","system_fingerprint":null,"service_tier":"default","choices":[{"index":0,"finish_reason":"stop","native_finish_reason":"STOP","message":{"role":"assistant","content":"hello","refusal":null,"reasoning":"private","reasoning_content":"private","reasoning_details":[{"type":"reasoning.encrypted","data":"opaque"}],"annotations":[]}}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4,"cost":0.001,"is_byok":false,"prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":0}}}"#;
        let reply = decode(OpenRouter, bytes).unwrap();
        assert_eq!(reply.reported_model, "google/gemini-3.5-flash-lite");
        assert_eq!(reply.text, "hello");
        assert_eq!(reply.input_tokens, Some(3));
        assert_eq!(reply.output_tokens, Some(1));
        assert!(!reply.text.contains("private"));
        let extra = br#"{"model":"google/gemini-3.5-flash-lite","choices":[{"index":0,"finish_reason":"stop","message":{"role":"assistant","content":"hello","reasoning_extra":"ignored","provider_metadata":{"x":1}}}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
        assert_eq!(decode(OpenRouter, extra).unwrap().text, "hello");
    }
    #[test]
    fn exact_consent_and_expiry() {
        let r = request(OpenRouter);
        let mut c = grant(&r);
        assert_eq!(c.check(&request(Sarvam)), Err(Error::Denied));
        assert_eq!(
            c.check(&Prepared::new(OpenRouter, "example", "hello", 31).unwrap()),
            Err(Error::Denied)
        );
        c.authorized_body.push(b' ');
        assert_eq!(c.check(&r), Err(Error::Denied));
        c.authorized_body.pop();
        c.deadline = Instant::now();
        assert_eq!(c.check(&r), Err(Error::Timeout));
    }
    #[test]
    fn offer_expiry_is_not_an_inference_deadline() {
        assert_eq!(cloud_run_budget(), Duration::from_secs(455));
        assert_eq!(TOTAL, Duration::from_secs(45));
        let r = request(OllamaCloud);
        let mut c = grant(&r);
        let before = Instant::now();
        let end = response_deadline(&r, &c).unwrap();
        assert!(end >= before + Duration::from_secs(300));
        assert!(end <= Instant::now() + Duration::from_secs(300));
        c.deadline = Instant::now();
        assert_eq!(response_deadline(&r, &c), Err(Error::Timeout));
        let local = request(OllamaLocal);
        let lease = grant(&local);
        assert_eq!(response_deadline(&local, &lease).unwrap(), lease.deadline);
    }
    #[test]
    fn mixed_and_special_answers_denied() {
        let good: SocketAddr = "8.8.8.8:443".parse().unwrap();
        assert!(safe_set(&[good]));
        assert!(!safe_set(&[]));
        assert!(!safe_set(&[good; 17]));
        for addr in [
            "0.0.0.0",
            "127.0.0.1",
            "10.0.0.1",
            "100.64.1.1",
            "169.254.169.254",
            "168.63.129.16",
            "172.16.0.1",
            "192.168.1.1",
            "198.18.0.1",
            "224.0.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "64:ff9b::1",
            "2002::1",
            "2001:db8::1",
            "3fff::1",
        ] {
            assert!(!safe_set(&[
                good,
                SocketAddr::new(addr.parse().unwrap(), 443)
            ]));
        }
    }
    #[test]
    fn normalize_text_and_unknown_usage() {
        for t in [OpenRouter, Sarvam] {
            let x = decode(t, OK.as_bytes()).unwrap();
            assert_eq!(x.output_tokens, None);
            assert_eq!(x.text, "hello");
        }
        let x=decode(OllamaLocal,br#"{"model":"example","message":{"role":"assistant","content":"short"},"done":true,"done_reason":"length","prompt_eval_count":4,"eval_count":1}"#).unwrap();
        assert_eq!(x.finish, Finish::Length);
        assert_eq!(x.output_tokens, Some(1));
    }
    #[test]
    fn ollama_cloud_discards_separate_thinking_without_accepting_tool_calls() {
        let with_thinking = OK.replace(
            "\"content\":\"hello\"",
            "\"content\":\"hello\",\"thinking\":\"private reasoning\"",
        );
        let reply = decode(OllamaCloud, with_thinking.as_bytes()).unwrap();
        assert_eq!(reply.text, "hello");
        assert!(!reply.text.contains("private reasoning"));
        assert_eq!(
            decode(OpenRouter, with_thinking.as_bytes()).unwrap().text,
            "hello"
        );
        let with_reasoning = OK.replace(
            "\"content\":\"hello\"",
            "\"content\":\"hello\",\"reasoning\":\"private reasoning\"",
        );
        assert_eq!(
            decode(OllamaCloud, with_reasoning.as_bytes()).unwrap().text,
            "hello"
        );
        assert_eq!(
            decode(OpenRouter, with_reasoning.as_bytes()).unwrap().text,
            "hello"
        );
        let both = with_thinking.replace(
            "\"thinking\":\"private reasoning\"",
            "\"thinking\":\"private reasoning\",\"reasoning\":\"other private text\"",
        );
        assert_eq!(decode(OllamaCloud, both.as_bytes()).unwrap().text, "hello");
        let malformed =
            with_reasoning.replace("\"reasoning\":\"private reasoning\"", "\"reasoning\":{}");
        assert_eq!(
            decode(OllamaCloud, malformed.as_bytes()).unwrap().text,
            "hello"
        );
        let empty = with_reasoning.replace("\"content\":\"hello\"", "\"content\":\"\"");
        let empty_reply = decode(OllamaCloud, empty.as_bytes()).expect("valid empty completion");
        assert_eq!(empty_reply.text, "");
        assert_eq!(empty_reply.finish, Finish::Stop);
        let incomplete =
            with_reasoning.replace("\"finish_reason\":\"stop\"", "\"finish_reason\":\"length\"");
        assert_eq!(
            decode(OllamaCloud, incomplete.as_bytes()).unwrap().finish,
            Finish::Length
        );
        let unconfirmed =
            with_reasoning.replace("\"finish_reason\":\"stop\"", "\"finish_reason\":null");
        assert_eq!(
            decode(OllamaCloud, unconfirmed.as_bytes()).err(),
            Some(Error::Protocol)
        );
        let tool = with_thinking.replace(
            "\"thinking\":\"private reasoning\"",
            "\"thinking\":\"private reasoning\",\"tool_calls\":[{}]",
        );
        assert_eq!(
            decode(OllamaCloud, tool.as_bytes()).err(),
            Some(Error::Protocol)
        );
    }
    #[tokio::test]
    async fn ollama_cloud_http_reply_keeps_answer_separate_from_thinking() {
        let body = OK.replace("\"content\":\"hello\"", "\"content\":\"hello\",\"thinking\":\"private reasoning\",\"reasoning\":\"other private text\"");
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let reply = fixture_for(raw, request(OllamaCloud)).await.unwrap();
        assert_eq!(reply.text, "hello");
    }
    #[test]
    fn rejected_cloud_content_shapes_stay_rejected_and_report_only_categories() {
        use serde_json::{json, Value};
        for (content, expected) in [
            (None, "response_content_missing"),
            (Some(Value::Null), "response_content_null"),
            (Some(json!("private\0marker")), "response_content_nul"),
            (
                Some(json!([{"text":"private-marker"}])),
                "response_content_array",
            ),
            (
                Some(json!({"private-member":"private-marker"})),
                "response_content_object",
            ),
            (Some(json!(17)), "response_content_scalar"),
            (Some(json!(true)), "response_content_scalar"),
        ] {
            let mut body: Value = serde_json::from_str(OK).unwrap();
            let message = body["choices"][0]["message"].as_object_mut().unwrap();
            if let Some(content) = content {
                message.insert("content".to_owned(), content);
            } else {
                message.remove("content");
            }
            let bytes = serde_json::to_vec(&body).unwrap();
            assert_eq!(cloud_body_stage(&bytes), expected);
            for target in [OpenRouter, Sarvam, OpenRouter, OllamaCloud] {
                assert_eq!(decode(target, &bytes).err(), Some(Error::Protocol));
            }
        }
        assert!(decode(OpenRouter, OK.as_bytes()).is_ok());
    }

    #[test]
    fn blank_cloud_completion_is_a_valid_empty_reply() {
        use serde_json::{json, Value};
        for content in [json!(""), json!(" \t\n")] {
            for finish in ["stop", "length"] {
                let mut body: Value = serde_json::from_str(OK).unwrap();
                body["choices"][0]["message"]["content"] = content.clone();
                body["choices"][0]["finish_reason"] = json!(finish);
                body["usage"] = json!({"prompt_tokens": 13, "completion_tokens": 0});
                let bytes = serde_json::to_vec(&body).unwrap();
                assert_eq!(cloud_body_stage(&bytes), "response_content_blank");
                for target in [OpenRouter, Sarvam, OllamaCloud] {
                    let reply = decode(target, &bytes).expect("valid empty completion");
                    assert_eq!(reply.text, "");
                    assert_eq!(reply.finish, if finish == "length" { Finish::Length } else { Finish::Stop });
                    assert_eq!((reply.input_tokens, reply.output_tokens), (Some(13), Some(0)));
                }
            }
        }
    }

    #[test]
    fn blank_cloud_completion_without_valid_receipt_stays_rejected() {
        use serde_json::{json, Value};
        for finish in ["tool_calls", "content_filter", "null"] {
            let mut body: Value = serde_json::from_str(OK).unwrap();
            body["choices"][0]["message"]["content"] = json!("");
            body["choices"][0]["finish_reason"] = json!(finish);
            let bytes = serde_json::to_vec(&body).unwrap();
            for target in [OpenRouter, Sarvam, OllamaCloud] {
                assert_eq!(decode(target, &bytes).err(), Some(Error::Protocol));
            }
        }
        let mut body: Value = serde_json::from_str(OK).unwrap();
        body["choices"][0]["message"]["content"] = json!("");
        body["choices"][0]["message"]["tool_calls"] = json!([{}]);
        let bytes = serde_json::to_vec(&body).unwrap();
        assert_eq!(decode(OpenRouter, &bytes).err(), Some(Error::Protocol));
    }

    #[test]
    fn rejected_cloud_body_reports_only_fixed_nonsecret_categories() {
        assert_eq!(cloud_body_stage(b"not json"), "response_json");
        assert_eq!(
            cloud_body_stage(br#"{"error":{"message":"private provider text"}}"#),
            "provider_error_envelope"
        );
        assert_eq!(cloud_body_stage(br#"{"choices":[]}"#), "response_choices");
        let no_text = OK.replace("\"content\":\"hello\"", "\"content\":null");
        assert_eq!(
            cloud_body_stage(no_text.as_bytes()),
            "response_content_null"
        );
        let extra = OK.replace(
            "\"content\":\"hello\"",
            "\"content\":\"hello\",\"reasoning_extra\":\"private text\"",
        );
        assert_eq!(
            cloud_body_stage(extra.as_bytes()),
            "response_message_fields"
        );
        let tools = OK.replace(
            "\"content\":\"hello\"",
            "\"content\":\"hello\",\"tool_calls\":[{}]",
        );
        assert_eq!(cloud_body_stage(tools.as_bytes()), "response_tool_calls");
    }
    #[test]
    fn reject_nontext_and_malformed() {
        for bad in [
            OK.replace("stop", "tool_calls"),
            OK.replace("assistant", "user"),
            OK.replace("null", "null,\"tool_calls\":[{}]"),
            OK.replace("hello", &"x".repeat(CLOUD_OUTPUT + 1)),
            OK.replace("hello", "hello\",\"content\":\"again"),
            "{}".into(),
        ] {
            assert!(decode(OpenRouter, bad.as_bytes()).is_err());
        }
        assert!(decode(OllamaLocal,br#"{"model":"example","message":{"role":"assistant","content":"partial"},"done":false,"done_reason":"stop"}"#).is_err());
    }
    #[tokio::test]
    async fn cloud_denied_without_vault_before_dns() {
        for t in [OpenRouter, Sarvam] {
            let r = request(t);
            let c = grant(&r);
            let (_keep, cancel) = oneshot::channel();
            assert_eq!(
                send(r, c, None, None, cancel).await.err(),
                Some(Error::Denied)
            );
        }
    }
    #[tokio::test]
    async fn no_local_dispatch_without_isolation() {
        let r = request(OllamaLocal);
        let c = grant(&r);
        let (_keep, cancel) = oneshot::channel();
        assert_eq!(
            send(r, c, None, None, cancel).await.err(),
            Some(Error::IsolationRequired)
        );
    }
    #[test]
    fn unrelated_isolation_is_not_evidence() {
        struct OtherModel;
        impl IsolationLease for OtherModel {
            fn covers(&self, _: &str, model: &str, _: Instant) -> bool {
                model == "other"
            }
        }
        let r = request(OllamaLocal);
        assert_eq!(
            isolation(&r, &grant(&r), Some(&OtherModel)),
            Err(Error::IsolationRequired)
        );
    }
    #[tokio::test]
    async fn cancellation_during_final_poll_wins() {
        let (tx, rx) = oneshot::channel();
        let work = async move {
            tx.send(()).unwrap();
            Ok(Reply {
                target: Target::OllamaLocal,
                reported_model: "fixture".into(),
                text: "discard".into(),
                finish: Finish::Stop,
                input_tokens: None,
                output_tokens: None,
            })
        };
        assert_eq!(
            bounded(work, rx, Instant::now() + TOTAL).await.err(),
            Some(Error::Cancelled)
        );
    }

    #[tokio::test]
    async fn cancellation_and_deadline() {
        let (tx, rx) = oneshot::channel();
        tx.send(()).unwrap();
        assert_eq!(
            bounded(std::future::pending::<Result<Reply, Error>>(), rx, Instant::now() + TOTAL)
                .await
                .err(),
            Some(Error::Cancelled)
        );
        let (_keep, rx) = oneshot::channel();
        assert_eq!(
            bounded(std::future::pending::<Result<Reply, Error>>(), rx, Instant::now())
                .await
                .err(),
            Some(Error::Timeout)
        );
    }
    // Test only the HTTP layer on an ephemeral loopback listener; no endpoint
    // override in production, no DNS lookup, no provider calls.
    async fn fixture(raw: String) -> Result<Reply, Error> {
        fixture_for(raw, request(OpenRouter)).await
    }
    async fn fixture_for(raw: String, r: Prepared) -> Result<Reply, Error> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let expected = r.payload().to_vec();
        let task = tokio::spawn(async move {
            let (mut io, _) = server.accept().await.unwrap();
            let mut buf = [0; 4096];
            let mut n = 0;
            while !buf[..n].ends_with(&expected) {
                let read = io.read(&mut buf[n..]).await.unwrap();
                assert_ne!(read, 0);
                n += read;
            }
            assert!(buf[..n].starts_with(b"POST /api/chat "));
            let head = std::str::from_utf8(&buf[..n - expected.len()])
                .unwrap()
                .to_ascii_lowercase();
            assert!(!head.contains("authorization:"));
            io.write_all(raw.as_bytes()).await.unwrap();
        });
        let response = builder(TOTAL)
            .build()
            .unwrap()
            .post(format!("http://{addr}/api/chat"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, media_type(r.target))
            .body(r.payload().to_vec())
            .send()
            .await
            .unwrap();
        task.await.unwrap();
        receive(response, &r).await
    }
    const PART: &str = r#"{"model":"example","created_at":"2026-03-01T00:00:00Z","message":{"role":"assistant","content":"cafÃ©"},"done":false}"#;
    const END: &str = r#"{"model":"example","message":{"role":"assistant","content":"!"},"done":true,"done_reason":"stop","prompt_eval_count":9,"eval_count":4,"total_duration":123,"load_duration":1,"prompt_eval_duration":2,"eval_duration":3}"#;

    #[tokio::test]
    async fn ollama_loopback_chunked_text_and_terminal_usage() {
        let wire = format!("{PART}\n{END}\n");
        let mut raw = "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson; charset=utf-8\r\nTransfer-Encoding: chunked\r\n\r\n".to_owned();
        for piece in [&wire[..17], &wire[17..]] {
            raw.push_str(&format!("{:x}\r\n{piece}\r\n", piece.len()));
        }
        raw.push_str("0\r\n\r\n");
        let x = fixture_for(raw, request(OllamaLocal)).await.unwrap();
        assert_eq!(x.text, "cafÃ©!");
        assert_eq!(x.finish, Finish::Stop);
        assert_eq!((x.input_tokens, x.output_tokens), (Some(9), Some(4)));
        for (mime, data) in [
            ("application/json", wire.clone()),
            ("application/x-ndjson", wire.trim_end().to_owned()),
            (
                "application/x-ndjson",
                format!("{wire}{{\"error\":\"late\"}}\n"),
            ),
        ] {
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n{data}",
                data.len()
            );
            assert_eq!(
                fixture_for(raw, request(OllamaLocal)).await.err(),
                Some(Error::Protocol)
            );
        }
    }
    #[test]
    fn ollama_rejects_untrusted_frames_and_budget_mismatch() {
        let r = Prepared::new(OllamaLocal, "example", "hello", 4).unwrap();
        let valid = format!("{PART}\n{END}\n");
        for bad in [
            PART.into(),
            format!("{valid}{END}\n"),
            valid.replace("example", "other"),
            valid.replacen("example", "other", 1),
            valid.replace("example", "example:cloud"),
            valid.replace("assistant", "tool"),
            valid.replace("\"done\":false", "\"done\":false,\"eval_count\":1"),
            valid.replace(
                "\"done\":false",
                "\"done\":false,\"remote_host\":\"remote\"",
            ),
            valid.replace(
                "\"content\":\"cafÃ©\"",
                "\"content\":\"cafÃ©\",\"tool_calls\":[]",
            ),
            valid.replace(
                "\"content\":\"!\"",
                "\"content\":\"!\",\"thinking\":\"secret\"",
            ),
            valid.replace("stop", "tool_calls"),
            valid.replace("\"eval_count\":4", "\"eval_count\":5"),
            valid.replace("\"eval_count\":4", "\"eval_count\":0"),
            valid.replace("\"eval_count\":4,", ""),
            valid.replace("\"prompt_eval_count\":9,", ""),
            valid.replace("\"eval_count\":4", "\"eval_count\":4,\"eval_count\":4"),
        ] {
            assert_eq!(
                decode_local(bad.as_bytes(), Some(&r)).err(),
                Some(Error::Protocol)
            );
        }
        let large = valid.replace("cafÃ©", &"a".repeat(OUTPUT));
        assert_eq!(
            decode_local(large.as_bytes(), Some(&r)).err(),
            Some(Error::TooLarge)
        );
    }
    #[tokio::test]
    async fn ordinary_text_receive_still_denies_native_tool_calls() {
        let body = r#"{"model":"example","choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"observe","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#;
        let raw = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        assert_eq!(fixture(raw).await.err(), Some(Error::ProtocolStage("response_tool_calls")));
    }

    #[tokio::test]
    async fn text_receive_admits_http_framing_before_decoding() {
        let too_large = OpenRouter.response_bound() + 1;
        let oversized = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {too_large}\r\n\r\n");
        assert_eq!(fixture(oversized).await.err(), Some(Error::TooLarge));
        let duplicate = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{OK}", OK.len());
        assert_eq!(fixture(duplicate).await.err(), Some(Error::ProtocolStage("response_headers")));
    }

    #[tokio::test]
    async fn non_success_http_does_not_turn_into_text() {
        for code in [401, 403, 408, 429, 500, 503] {
            let res = fixture(format!(
                "HTTP/1.1 {code} Error\r\nContent-Length: 0\r\n\r\n"
            ))
            .await;
            assert_eq!(res.err(), Some(Error::Http(code)));
        }
    }
    // Synthetic OpenRouter Chat Completions fixtures: docs permit an optional
    // choice.error; deliberately pair it with valid text to test fail-closed
    // behavior rather than claim this exact mixed response was observed.
    #[tokio::test]
    async fn openrouter_choice_error_never_releases_companion_text() {
        let mut value: serde_json::Value = serde_json::from_str(OK).unwrap();
        for error in [
            json!({"error":{"code":502,"message":"secret-provider-detail"}}),
            json!({"code":502,"message":"secret-provider-detail"}),
        ] {
            value["choices"][0]["error"] = error;
            let body = value.to_string();
            let raw = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            assert_eq!(
                fixture_for(raw, request(OpenRouter)).await.err(),
                Some(Error::ProtocolStage("provider_error_envelope"))
            );
        }
        // Null is not an error. Preserve normal replies and usage.
        value["choices"][0]["error"] = serde_json::Value::Null;
        value["usage"] = json!({"prompt_tokens":9,"completion_tokens":4});
        let body = value.to_string();
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let reply = fixture_for(raw, request(OpenRouter)).await.unwrap();
        assert_eq!(reply.text, "hello");
        assert_eq!(
            (reply.input_tokens, reply.output_tokens),
            (Some(9), Some(4))
        );
        value["model"] = json!("example-other");
        let body = value.to_string();
        let raw = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(
            fixture_for(raw, request(OpenRouter)).await.err(),
            Some(Error::ProtocolStage("response_model"))
        );
    }

    #[tokio::test]
    async fn compatible_response_cannot_substitute_a_different_model() {
        for target in [OpenRouter, Sarvam] {
            let body = OK.replace("example", "example-version");
            let raw = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            assert_eq!(
                fixture_for(raw, request(target)).await.err(),
                Some(Error::ProtocolStage("response_model"))
            );
        }
    }

    #[tokio::test]
    async fn loopback_http() {
        let headers = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n";
        let reply = fixture(format!("{headers}Content-Length: {}\r\n\r\n{OK}", OK.len()))
            .await
            .unwrap();
        assert_eq!(reply.text, "hello");
        assert_eq!(
            fixture("HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\n\r\n".into())
                .await
                .err(),
            Some(Error::Http(429))
        );
        let chunked = format!(
            "{headers}Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            CLOUD_RESPONSE + 1,
            "x".repeat(CLOUD_RESPONSE + 1)
        );
        assert_eq!(fixture(chunked).await.err(), Some(Error::TooLarge));
        assert_eq!(
            fixture(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n"
                    .into()
            )
            .await
            .err(),
            Some(Error::Http(307))
        );
        assert_eq!(
            fixture(format!("{headers}Content-Length: 5000000\r\n\r\n"))
                .await
                .err(),
            Some(Error::TooLarge)
        );
        assert_eq!(
            fixture(format!(
                "{headers}Content-Encoding: gzip\r\nContent-Length: 0\r\n\r\n"
            ))
            .await
            .err(),
            Some(Error::ProtocolStage("response_headers"))
        );
    }
}

// Deliberately unregistered until the durable scope/admission caller exists.
#[path = "smartbridge_tool_wire.rs"]
pub(crate) mod tool_wire;
#[path = "sb22_codec.rs"]
pub(crate) mod sb22_codec;
#[path = "sb22_gateway.rs"]
pub(crate) mod sb22_gateway;










#[cfg(test)]
mod image_response_tests {
    use super::*;
    #[test]
    fn dedicated_image_response_exceeds_chat_limit_without_using_structured_chat() {
        let inline = "YWJj".repeat(CLOUD_RESPONSE as usize / 4 + 1);
        let body = serde_json::to_vec(&json!({
            "data":[{"b64_json":inline,"media_type":"image/png"}],
            "usage":{"prompt_tokens":8}
        })).unwrap();
        assert!(body.len()>CLOUD_RESPONSE as usize);
        let images=decode_images(&body,1).unwrap();
        assert_eq!(images[0].b64_json,inline);
        assert_eq!(images[0].usage.as_ref().unwrap()["prompt_tokens"],8);
        assert!(decode_images(&body,2).is_err());
        assert!(decode_images(br#"{"data":[]}"#,1).is_err());
        assert!(decode_images(br#"{"data":[{"url":"https://example.invalid/"}]}"#,1).is_err());
        assert!(decode_images(br#"{"data":[{"b64_json":"AAAA","media_type":"text/html"}]}"#,1).is_err());
    }
}

#[test]
fn rc09_provider_metadata_is_scoped_and_does_not_assert_access() {
    let page = discover_page(Target::Sarvam,br#"{"data":[
        {"id":"alpha","type":"chat","access":"provisioned","capabilities":["tools"]},
        {"id":"beta","type":"chat","access":"standard"},
        {"id":"bad","type":"chat","access":"provisioned"},{"id":"bad","type":"chat"},
        {"id":"voice","type":"tts","access":"provisioned"}]}"#).unwrap();
    assert_eq!(page.provisioned,vec!["alpha"]);
    assert_eq!(page.declared_tools,vec!["alpha"]);
    assert!(page.image_output.is_empty());
    for status in [400,401,403,404,422,429] {
        assert!(error_is_definitive_rejection(&Error::Http(status)));
    }
    for error in [Error::Http(408),Error::Http(502),Error::Network,Error::Cancelled,Error::Protocol,Error::Timeout] {
        assert!(!error_is_definitive_rejection(&error));
    }
}

#[test]
fn rc09_image_error_stages_have_no_provider_data() {
    assert_eq!(decode_images(br#"{"error":"private"}"#,1).unwrap_err(),Error::ProtocolStage("missing image data"));
    assert_eq!(decode_images(br#"{"data":[{"url":"private"}]}"#,1).unwrap_err(),Error::ProtocolStage("missing inline image"));
    let v=decode_images(br#"{"data":[{"b64_json":"AA==","mime_type":"image/jpeg"}]}"#,1).unwrap();
    assert_eq!(v[0].media_type,"image/jpeg");
}
