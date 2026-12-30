//! Auxiliary image completions must not pile up behind the single chat slot.
//! The task-local clock follows the future, not the runtime worker thread.
use super::{Content, ContentPart, InferenceRequest};
use serde_json::{json, Value};
use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const TIMEOUT: &str =
    "Local image inference timed out. No reliable observation; retry with a smaller region.";
tokio::task_local! { static DEADLINE: Instant; }

pub(crate) async fn within<T>(
    end: Instant,
    future: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    let end = DEADLINE.try_with(|outer| end.min(*outer)).unwrap_or(end);
    if Instant::now() >= end {
        return Err(TIMEOUT.into());
    }
    let result = tokio::time::timeout_at(end.into(), DEADLINE.scope(end, future))
        .await
        .map_err(|_| TIMEOUT)?;
    // Tokio cannot interrupt a long synchronous poll. Never accept late data.
    if Instant::now() >= end {
        return Err(TIMEOUT.into());
    }
    result
}

pub(super) fn auxiliary(request: &InferenceRequest) -> bool {
    request.tools.is_none() && request.conversation_history.iter().any(|turn| {
        matches!(&turn.content, Content::Multimodal(parts) if parts.iter().any(|part| matches!(part, ContentPart::image_url{..})))
    })
}

// Owned by the verified resident manager. Never lock or retire the chat
// manager on a vision timeout. Only vision requests pass through this gate.
#[derive(Default)]
pub(super) struct Gate {
    busy: AtomicBool,
    unconfirmed: AtomicBool,
}
pub(super) struct Permit<'a>(&'a Gate);
impl Gate {
    pub(super) fn acquire(&self) -> Result<Permit<'_>, String> {
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .map(|_| Permit(self))
            .map_err(|_| "An image read is already running; capture fresh state later.".into())
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl Permit<'_> {
    // Never erase an active slot: another client (notably ordinary chat)
    // may already be using it. Probe only our verified resident endpoint.
    async fn confirm_idle(&self, client: &reqwest::Client, port: u16, key: &str) -> bool {
        let probe = async {
            let response = client
                .get(format!("http://127.0.0.1:{port}/slots"))
                .bearer_auth(key)
                .header("Connection", "close")
                .send()
                .await
                .ok()?;
            if !response.status().is_success() {
                return None;
            }
            let bytes = collect(response, 128 * 1024).await.ok()?;
            let slots: Value = serde_json::from_slice(&bytes).ok()?;
            idle(&slots).then_some(())
        };
        let released = matches!(
            tokio::time::timeout(Duration::from_millis(350), probe).await,
            Ok(Some(()))
        );
        if released {
            self.0.unconfirmed.store(false, Ordering::Release);
        }
        released
    }

    // Keep the timeout future in its own scope. A match on timeout_at(...).await
    // can otherwise retain the stalled response through the idle probe.
    async fn exchange_until<T>(
        &self,
        cutoff: Instant,
        exchange: impl Future<Output = T>,
    ) -> Option<T> {
        // Request serialization is synchronous. Tokio polls the inner future
        // first, even when the timer has expired during preparation.
        if Instant::now() >= cutoff {
            return None;
        }
        self.0.unconfirmed.store(true, Ordering::Release);
        let result = tokio::time::timeout_at(cutoff.into(), exchange)
            .await
            .ok()?;
        (Instant::now() < cutoff).then_some(result)
    }

    pub(super) async fn request(
        &self,
        client: &reqwest::Client,
        port: u16,
        key: &str,
        body: &mut Value,
    ) -> Result<Value, String> {
        if key.is_empty() {
            return Err("Local image endpoint unavailable".into());
        }
        // A disconnected client alone is not evidence of server-side release.
        // Stop/drop or a failed idle probe quarantines only future images.
        if self.0.unconfirmed.load(Ordering::Acquire) && !self.confirm_idle(client, port, key).await
        {
            return Err("Previous image inference has not been confirmed idle. Use local text recognition or retry later.".into());
        }
        let end = DEADLINE.try_with(|end| *end).map_err(|_| TIMEOUT)?;
        // Reserve part of this same budget to check actual server release.
        let remaining = end.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(750) {
            return Err(TIMEOUT.into());
        }
        let cutoff = end - Duration::from_millis(500);
        // Version-dependent decode limit, never a substitute for our timer.
        body["t_max_predict_ms"] = json!(remaining.as_millis() as u64 - 600);
        body["stream"] = json!(true);
        let post = client
            .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .bearer_auth(key)
            .header("Connection", "close")
            .json(body);
        let exchange = async {
            let response = post
                .send()
                .await
                .map_err(|_| "Local image request failed")?;
            if !response.status().is_success() {
                return Err(format!("llama-server error {}", response.status()));
            }
            completion(&collect(response, 2 * 1024 * 1024).await?)
        };
        match self.exchange_until(cutoff, exchange).await {
            Some(Ok(result)) => {
                self.0.unconfirmed.store(false, Ordering::Release);
                Ok(result)
            }
            Some(Err(error)) => Err(error),
            None if !self.0.unconfirmed.load(Ordering::Acquire) => Err(TIMEOUT.into()),
            None => {
                if self.confirm_idle(client, port, key).await {
                    Err(TIMEOUT.into())
                } else {
                    Err(format!(
                        "{TIMEOUT} Server release not confirmed; further image inference paused."
                    ))
                }
            }
        }
    }
}

fn idle(slots: &Value) -> bool {
    matches!(slots.as_array().map(Vec::as_slice),Some([slot]) if slot["is_processing"].as_bool()==Some(false))
}

// A dedicated, non-pooled streaming connection makes disconnect visible to
// the server during generation. Bound memory and refuse truncated streams.
async fn collect(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Image stream interrupted")?
    {
        if chunk.len() > limit - bytes.len() {
            return Err("Image response too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn completion(bytes: &[u8]) -> Result<Value, String> {
    const BAD: &str = "Incomplete or invalid local image response";
    let mut text = String::new();
    let mut reason = None;
    let mut model = None;
    for line in std::str::from_utf8(bytes).map_err(|_| BAD)?.lines() {
        if line.trim().is_empty() || line.starts_with(':') {
            continue;
        }
        let data = line.strip_prefix("data:").ok_or(BAD)?.trim();
        if data == "[DONE]" {
            let finish = reason.ok_or(BAD)?;
            if text.trim().is_empty() {
                return Err(BAD.into());
            }
            return Ok(
                json!({"model":model,"choices":[{"message":{"content":text},"finish_reason":finish}]}),
            );
        }
        let event: Value = serde_json::from_str(data).map_err(|_| BAD)?;
        if let Some(name) = event["model"].as_str() {
            if model.as_deref().is_some_and(|prior| prior != name) {
                return Err(BAD.into());
            }
            model = Some(name.to_owned());
        }
        let choices = event["choices"].as_array().ok_or(BAD)?;
        if choices.is_empty() && event["usage"].is_object() {
            continue;
        }
        if choices.len() != 1 || reason.is_some() {
            return Err(BAD.into());
        }
        let choice = &choices[0];
        let delta = &choice["delta"];
        if !delta["tool_calls"].is_null() {
            return Err(BAD.into());
        }
        if !delta["content"].is_null() {
            text.push_str(delta["content"].as_str().ok_or(BAD)?)
        }
        if !choice["finish_reason"].is_null() {
            reason = Some(match choice["finish_reason"].as_str() {
                Some("stop") => "stop",
                Some("length") => "length",
                _ => return Err(BAD.into()),
            });
        }
    }
    Err(BAD.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn image_stream_requires_terminal_evidence_and_no_tool_calls() {
        let partial = "data: {\"choices\":[{\"delta\":{\"content\":\"synthetic ☀\"}}]}\r\n\r\n";
        let finished = format!(
            "{partial}data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\n"
        );
        assert!(completion(partial.as_bytes()).is_err());
        assert!(completion(finished.as_bytes()).is_err());
        let full = format!("{finished}data: [DONE]\n\n");
        assert_eq!(
            completion(full.as_bytes()).unwrap()["choices"][0]["message"]["content"],
            "synthetic ☀"
        );
        assert!(completion(full.replace("content", "tool_calls").as_bytes()).is_err());
    }
    #[test]
    fn server_release_requires_positive_idle_evidence() {
        assert!(!idle(&json!([])));
        assert!(!idle(&json!([{}])));
        assert!(!idle(&json!([{"is_processing":true}])));
        assert!(idle(&json!([{"is_processing":false}])));
    }
    #[tokio::test]
    async fn expired_capture_cannot_start_or_publish_late_inference() {
        let expired =
            within::<()>(Instant::now(), async { panic!("expired image was polled") }).await;
        assert_eq!(expired, Err(TIMEOUT.into()));
        let late = within(Instant::now() + Duration::from_millis(5), async {
            // Simulate synchronous serialization that overruns its poll.
            std::thread::sleep(Duration::from_millis(10));
            Ok("stale observation")
        })
        .await;
        assert_eq!(late, Err(TIMEOUT.into()));
    }
    #[tokio::test]
    async fn expired_preparation_does_not_dispatch_or_quarantine() {
        let gate = Gate::default();
        let permit = gate.acquire().unwrap();
        let result: Option<()> = permit
            .exchange_until(Instant::now(), async { panic!("expired POST was polled") })
            .await;
        assert!(result.is_none());
        assert!(!gate.unconfirmed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn timeout_drops_exchange_before_recovery_and_preserves_quarantine() {
        let gate = Gate::default();
        let permit = gate.acquire().unwrap();
        let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();
        let stalled = async move {
            let _connection = tx;
            std::future::pending::<()>().await
        };
        match permit
            .exchange_until(Instant::now() + Duration::from_millis(30), stalled)
            .await
        {
            None => assert!(matches!(
                rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            )),
            Some(_) => panic!("stalled exchange completed"),
        }
        assert!(gate.unconfirmed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn caller_cancel_releases_permit_but_requires_idle_confirmation() {
        let gate = Gate::default();
        let request = async {
            let permit = gate.acquire().unwrap();
            permit
                .exchange_until(
                    Instant::now() + Duration::from_secs(10),
                    std::future::pending::<()>(),
                )
                .await
        };
        tokio::select! {
            biased;
            _ = request => panic!("stalled exchange completed"),
            _ = std::future::ready(()) => (),
        }
        let _retry = gate.acquire().unwrap();
        assert!(gate.unconfirmed.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn timeout_releases_inference_and_allows_subsequent_chat() {
        let manager = super::super::ModelManager::new();
        let gate = &manager.vision_gate;
        let end = Instant::now() + Duration::from_millis(50);
        let result = within(end, async {
            let _permit = gate.acquire()?;
            let _lease = manager.inference_activity_lease().await;
            assert!(gate.acquire().is_err());
            within(end + Duration::from_secs(30), async {
                assert_eq!(DEADLINE.get(), end);
                std::future::pending::<Result<(), String>>().await
            })
            .await
        })
        .await;
        assert_eq!(result, Err(TIMEOUT.into()));
        assert!(gate.acquire().is_ok());
        assert!(manager.inference_activity_gate.try_write().is_ok());
        let _chat = manager.inference_activity_gate.try_read().unwrap();
    }
    // Synthetic one-slot loopback fixture. It cannot accept chat until the
    // interrupted image connection is actually closed. No device or model.
    #[tokio::test]
    async fn stalled_image_stream_disconnects_before_next_chat() {
        stalled_stream(false).await;
    }
    #[tokio::test]
    async fn busy_after_disconnect_quarantines_images_not_chat() {
        stalled_stream(true).await;
    }
    async fn stalled_stream(busy: bool) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = async {
            let (mut image, _) = listener.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = image.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"POST /v1/chat/completions "));
            image.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 12345\r\nConnection: close\r\n\r\ndata: ").await.unwrap();
            // Read through any remainder of the request to FIN/reset.
            loop {
                match image.read(&mut buf).await {
                    Ok(0) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => break,
                    Err(e) => panic!("{e}"),
                    Ok(_) => (),
                }
            }
            // Busy remains busy on the second image attempt: there must
            // be another GET, not a queued image POST or a reset request.
            for _ in 0..if busy { 2 } else { 1 } {
                let (mut probe, _) = listener.accept().await.unwrap();
                let n = probe.read(&mut buf).await.unwrap();
                assert!(buf[..n].starts_with(b"GET /slots "));
                let slots = json!([{"is_processing":busy}]).to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{slots}",
                    slots.len()
                );
                probe.write_all(reply.as_bytes()).await.unwrap();
            }
            let (mut chat, _) = listener.accept().await.unwrap();
            let n = chat.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"POST /chat "));
            chat.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
                .await
                .unwrap();
        };
        let caller = async {
            let gate = Gate::default();
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let read = within(Instant::now() + Duration::from_millis(1000), async {
                let permit = gate.acquire()?;
                let mut body = json!({});
                let result = permit.request(&client, port, "synthetic", &mut body).await;
                assert_eq!(body["stream"], true);
                assert!(body["t_max_predict_ms"].as_u64().unwrap() <= 400);
                result
            })
            .await;
            if busy {
                assert!(read.unwrap_err().contains("not confirmed"));
                let retry = within(Instant::now() + Duration::from_secs(2), async {
                    gate.acquire()?
                        .request(&client, port, "synthetic", &mut json!({}))
                        .await
                })
                .await;
                assert!(retry.unwrap_err().contains("not been confirmed idle"));
            } else {
                assert_eq!(read, Err(TIMEOUT.into()));
            }
            assert_eq!(gate.unconfirmed.load(Ordering::Acquire), busy);
            assert!(gate.acquire().is_ok());
            let chat = client
                .post(format!("http://127.0.0.1:{port}/chat"))
                .send()
                .await
                .unwrap();
            assert_eq!(chat.text().await.unwrap(), "OK");
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(server, caller);
        })
        .await
        .expect("chat remained blocked");
    }
}
