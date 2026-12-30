// Client for the resident embedding service — the small, permanent llama.cpp
// server (EmbeddingGemma-2, 270M text module, CPU-only) that sits BESIDE the
// chat model's llama-server, on its own port, independent of every model's
// load/offload/switch lifecycle. Chat memory recall only requires vectors;
// when this service is down recall degrades honestly to the lexical lane —
// it never blocks a send and never fails a turn.
//
// Task prefixes follow the EmbeddingGemma-2 developer guide (mismatched
// prefixes measurably drop retrieval quality — see semantic_memory.rs).

use serde_json::Value;

pub const EMBED_MODEL_LABEL: &str = "embeddinggemma-2";
/// Env override: full path to an embed-server executable (qualification and
/// scratch lanes run the server WITHOUT installing anything in the live
/// tree). Absent = the install-site path under RUNTIMES is used.
pub const ENV_EMBED_EXE: &str = "UNOONE_EMBED_SERVER_EXE";
/// Env override: path to the embedding model GGUF.
pub const ENV_EMBED_MODEL: &str = "UNOONE_EMBED_MODEL";
/// Env override: point at an ALREADY-RUNNING embed server instead of
/// spawning one (qualification harness attaches to the scratch server).
pub const ENV_EMBED_PORT: &str = "UNOONE_EMBED_PORT";

/// Keep both voices. Some scripts, rare CJK and emoji can fall back to
/// several byte tokens per scalar. Bound UTF-8 bytes as well as characters,
/// reserving room for the prompt and special tokens below -ub 4096. This is
/// a conservative input budget, not a tokenizer or a translation step.
pub fn embed_turn_text(user_message: &str, assistant_message: &str) -> String {
    let user = clip(user_message, 1500, 1984);
    let assistant = clip(assistant_message, 1500, 1984);
    format!("{}{user}\n{assistant}", crate::semantic_memory::DOC_PREFIX)
}

pub fn embed_query_text(query: &str) -> String {
    format!(
        "{}{}",
        crate::semantic_memory::QUERY_PREFIX,
        clip(query, 2000, 3968)
    )
}

fn clip(text: &str, max_chars: usize, max_bytes: usize) -> &str {
    let end = text
        .char_indices()
        .take(max_chars)
        .map(|(i, c)| i + c.len_utf8())
        .take_while(|end| *end <= max_bytes)
        .last()
        .unwrap_or(0);
    &text[..end]
}

#[derive(Debug, Clone)]
pub struct EmbedClient {
    pub base: String,
    pub model: String,
}

impl EmbedClient {
    pub fn new(port: u16) -> Self {
        Self {
            base: format!("http://127.0.0.1:{}", port),
            model: EMBED_MODEL_LABEL.to_string(),
        }
    }

    /// Cheap liveness probe (the server answers /health without the model
    /// fully warm only after load; embeddings wait for the ready state, so
    /// callers treat false as "degrade", never as "retry forever").
    pub fn health(&self, timeout_ms: u64) -> bool {
        let client = match reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_millis(timeout_ms))
            .build()
        {
            Ok(client) => client,
            Err(_) => return false,
        };
        let Ok(response) = client.get(format!("{}/health", self.base)).send() else {
            return false;
        };
        if !response.status().is_success() {
            return false;
        }
        use std::io::Read;
        let mut bytes = Vec::new();
        response.take(65537).read_to_end(&mut bytes).is_ok()
            && bytes.len() <= 65536
            && serde_json::from_slice::<Value>(&bytes)
                .is_ok_and(|body| body.get("status").and_then(Value::as_str) == Some("ok"))
    }

    /// Embed texts in one batched call (the server batches internally — a
    /// settled turn and a recall query each pay one round trip). Returns one
    /// vector per input, in order.
    pub fn embed_texts(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        self.embed_with_timeout(texts, std::time::Duration::from_secs(10))
    }

    pub(crate) fn embed_with_timeout(
        &self,
        texts: &[String],
        timeout: std::time::Duration,
    ) -> Result<Vec<Vec<f32>>, String> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|e| format!("Embed client build failed: {}", e))?;
        let body = serde_json::json!({ "input": texts, "model": self.model });
        let response = client
            .post(format!("{}/v1/embeddings", self.base))
            .json(&body)
            .send()
            .map_err(|e| format!("Embed request failed: {}", e))?;
        if !response.status().is_success() {
            return Err(format!("Embed endpoint returned {}", response.status()));
        }
        // Bound even chunked responses before allocating the JSON tree.
        use std::io::Read;
        let cap = texts.len().saturating_mul(64 * 1024).min(16 * 1024 * 1024);
        let mut bytes = Vec::new();
        response
            .take(cap as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Embed response read failed")?;
        if bytes.len() > cap {
            return Err("Embed response oversized".into());
        }
        let parsed: Value =
            serde_json::from_slice(&bytes).map_err(|_| "Embed response parse failed")?;
        parse_embeddings(&parsed, texts.len())
    }
}

/// Parse the /v1/embeddings shape strictly: one vector per input, in order,
/// all dims equal. Malformed shapes are errors, never partial vectors.
fn parse_embeddings(parsed: &Value, expected: usize) -> Result<Vec<Vec<f32>>, String> {
    let data = parsed
        .get("data")
        .and_then(Value::as_array)
        .ok_or("Embed response has no data array")?;
    if expected == 0 || data.len() != expected {
        return Err("Unexpected embedding response count".into());
    }
    let mut ordered = vec![None; expected];
    for item in data {
        let index = match item.get("index") {
            None if expected == 1 => 0,
            index => index
                .and_then(Value::as_u64)
                .and_then(|i| usize::try_from(i).ok())
                .ok_or("Invalid embedding index")?,
        };
        let slot = ordered
            .get_mut(index)
            .ok_or("Embedding index out of bounds")?;
        if slot.is_some() {
            return Err("Duplicate embedding index".into());
        }
        let values = item
            .get("embedding")
            .and_then(Value::as_array)
            .filter(|v| v.len() == crate::semantic_memory::EMBED_DIM)
            .ok_or("Missing or incompatible embedding vector")?;
        let vector: Vec<f32> = values
            .iter()
            .map(|v| {
                v.as_f64()
                    .map(|x| x as f32)
                    .filter(|x| x.is_finite())
                    .ok_or("Invalid embedding coordinate")
            })
            .collect::<Result<_, _>>()?;
        if !vector.iter().any(|x| *x != 0.0) {
            return Err("Empty embedding direction".into());
        }
        *slot = Some(vector);
    }
    ordered
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "Missing embedding index".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_and_clipping_follow_the_contract() {
        let turn = embed_turn_text("what did I decide about X?", "You decided X matters.");
        assert!(turn.starts_with("title: none | text: "));
        assert!(turn.contains("what did I decide about X?"));
        let long_query = "z".repeat(3000);
        let q = embed_query_text(&long_query);
        assert!(q.starts_with("task: search result | query: "));
        assert_eq!(
            q.chars().count(),
            "task: search result | query: ".chars().count() + 2000
        );
        let user = "हिंदी 日本語 العربية 👋🏿".repeat(1000);
        let reply = "தமிழ் 한글 🦋".repeat(1000);
        let doc = embed_turn_text(&user, &reply);
        assert!(doc.len() < 4096);
        let (left, right) = doc
            .strip_prefix("title: none | text: ")
            .unwrap()
            .split_once('\n')
            .unwrap();
        assert!(!left.is_empty() && user.starts_with(left));
        assert!(!right.is_empty() && reply.starts_with(right));
        let query = embed_query_text(&user);
        assert!(query.len() < 4096);
        assert!(user.starts_with(query.strip_prefix("task: search result | query: ").unwrap()));
    }

    #[test]
    fn parse_embeddings_is_strict() {
        use crate::semantic_memory::EMBED_DIM;
        use serde_json::json;
        let row = |i: usize, x: f64| json!({"index": i, "embedding": vec![x; EMBED_DIM]});
        let ok = json!({"data":[row(1, 0.3),row(0, 0.1)]});
        let vectors = parse_embeddings(&ok, 2).unwrap();
        assert_eq!(vectors[1][1], 0.3);
        assert!(parse_embeddings(&ok, 1).is_err());
        assert!(parse_embeddings(&json!({"data":[row(0,1.),row(0,1.)]}), 2).is_err());
        for bad in [
            json!({}),
            json!({"embedding":[1.]}),
            row(0, 0.),
            row(0, 1e100),
            row(1, 1.),
        ] {
            assert!(parse_embeddings(&json!({"data":[bad]}), 1).is_err());
        }
    }
}
