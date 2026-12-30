//! Strict unary chat-completions subset. Decoding does not authorize a call.
//! Only the native assistant projection is suitable for same-stage replay;
//! registered IDs are local and never substituted into provider messages.
use serde::de::{self, value::MapAccessDeserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use std::{collections::HashSet, fmt, marker::PhantomData};

pub(crate) struct Decoded {
    pub(crate) text: Option<String>,
    pub(crate) calls: Vec<(String, String, String)>,
    pub(crate) assistant: Value,
    pub(crate) input: Option<u64>,
    pub(crate) output: Option<u64>,
    pub(crate) cached_input: Option<u64>,
    pub(crate) reasoning: Option<u64>,
}

// Derived structs also deserialize positional JSON arrays. Require maps and
// deserialize directly from the wire so duplicate fields cannot collapse.
struct Object<T>(T);
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct MapOnly<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for MapOnly<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("object")
            }
            fn visit_map<M: MapAccess<'de>>(self, m: M) -> Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(m)).map(Object)
            }
        }
        d.deserialize_map(MapOnly(PhantomData))
    }
}

#[derive(Deserialize)]
struct Envelope {
    model: String,
    choices: [Object<Choice>; 1],
    usage: Option<Object<Usage>>,
    object: Option<String>,
    #[serde(default)]
    error: (),
    id: Option<String>,
    created: Option<u64>,
    provider: Option<String>,
    system_fingerprint: Option<String>,
    service_tier: Option<String>,
}

#[derive(Deserialize)]
struct Choice {
    index: u32,
    finish_reason: String,
    native_finish_reason: Option<String>,
    message: Object<Message>,
    #[serde(default)]
    error: (),
    #[serde(default)]
    logprobs: (),
}

#[derive(Deserialize)]
struct Message {
    role: String,
    content: Option<String>,
    tool_calls: Option<Vec<Object<Call>>>,
    #[serde(default)]
    refusal: Option<String>,
    #[serde(default)]
    audio: (),
    #[serde(default)]
    function_call: (),
    annotations: Option<serde_json::Value>,
    // Provider reasoning metadata is never surfaced as the answer. Encrypted
    // reasoning_details may be replayed only as provider state for tool calls.
    thinking: Option<serde_json::Value>,
    reasoning: Option<serde_json::Value>,
    reasoning_content: Option<serde_json::Value>,
    reasoning_details: Option<serde_json::Value>,
}

fn default_function() -> String { "function".to_owned() }

#[derive(Deserialize)]
struct Call {
    id: String,
    #[serde(rename = "type", default = "default_function")]
    kind: String,
    function: Object<Function>,
    /// OpenAI-compatible providers (including Ollama Cloud) include the
    /// tool-call position. It is not part of replay identity and is ignored.
    #[serde(default)]
    index: Option<u64>,
    #[serde(default)]
    extra_content: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct Function {
    name: String,
    arguments: String,
}

#[derive(Default, Deserialize)]
struct Usage {
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    total_tokens: Option<u64>,
    prompt_tokens_details: Option<Object<PromptDetails>>,
    completion_tokens_details: Option<Object<CompletionDetails>>,
    cost: Option<f64>,
    is_byok: Option<bool>,
    cost_details: Option<Object<CostDetails>>,
}
#[derive(Deserialize)]
struct PromptDetails {
    cached_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    audio_tokens: Option<u64>,
    video_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct CompletionDetails {
    reasoning_tokens: Option<u64>,
    audio_tokens: Option<u64>,
    accepted_prediction_tokens: Option<u64>,
    rejected_prediction_tokens: Option<u64>,
    image_tokens: Option<u64>,
}
#[derive(Deserialize)]
struct CostDetails {
    upstream_inference_cost: Option<f64>,
    upstream_inference_prompt_cost: Option<f64>,
    upstream_inference_completions_cost: Option<f64>,
}

// Validate arbitrary argument objects recursively, including escaped-key
// collisions inside arrays, without normalizing the original JSON string.
struct Unique;
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(Unique)
    }
}
impl<'de> Visitor<'de> for Unique {
    type Value = Unique;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unambiguous JSON")
    }
    fn visit_map<M: MapAccess<'de>>(self, mut m: M) -> Result<Unique, M::Error> {
        let mut keys = HashSet::new();
        while let Some(key) = m.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(de::Error::custom("duplicate key"));
            }
            m.next_value::<Unique>()?;
        }
        Ok(Unique)
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut s: S) -> Result<Unique, S::Error> {
        while s.next_element::<Unique>()?.is_some() {}
        Ok(Unique)
    }
    fn visit_str<E>(self, _: &str) -> Result<Unique, E> {
        Ok(Unique)
    }
    fn visit_unit<E>(self) -> Result<Unique, E> {
        Ok(Unique)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Unique, E> {
        Ok(Unique)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Unique, E> {
        Ok(Unique)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Unique, E> {
        Ok(Unique)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Unique, E> {
        Ok(Unique)
    }
}

fn wire_id(id: &str, limit: usize) -> bool {
    (1..=limit).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

pub(crate) fn decode(
    body: &[u8],
    model: &str,
    allowed: &[(String, String)],
) -> Result<Decoded, &'static str> {
    if body.len() > 1024 * 1024 {
        return Err("response_size");
    }
    let Object(env): Object<Envelope> =
        serde_json::from_slice(body).map_err(|_| "tool_response_schema")?;
    if !super::model_matches(model, &env.model) {
        return Err("response_model");
    }
    let [Object(choice)] = env.choices;
    let Object(msg) = choice.message;
    if env
        .object
        .as_deref()
        .is_some_and(|s| s != "chat.completion")
        || choice.index != 0
        || msg.role != "assistant"
    {
        return Err("tool_response_schema");
    }
    let usage = env.usage.map(|v| v.0).unwrap_or_default();
    let (input, output) = (usage.prompt_tokens, usage.completion_tokens);
    let cached_input = usage
        .prompt_tokens_details
        .as_ref()
        .and_then(|details| details.0.cached_tokens);
    let reasoning = usage
        .completion_tokens_details
        .as_ref()
        .and_then(|details| details.0.reasoning_tokens);
    let _ = usage.total_tokens;
    let mut aliases = HashSet::new();
    let mut registered = HashSet::new();
    for (alias, id) in allowed {
        if !wire_id(alias, 64)
            || id.is_empty()
            || !id.bytes().all(|b| b.is_ascii_graphic())
            || !aliases.insert(alias)
            || !registered.insert(id)
        {
            return Err("tool_registry");
        }
    }
    let native = choice.native_finish_reason.as_deref();
    let reasoning_details = msg.reasoning_details.clone();
    let reasoning_content = msg.reasoning_content.clone();
    let refusal = msg.refusal.clone().filter(|r| !r.trim().is_empty());
    let mut calls = Vec::new();
    let mut assistant = json!({"role":"assistant", "content": msg.content});
    let tool_calls = msg.tool_calls.filter(|batch| !batch.is_empty());
    let text = match (choice.finish_reason.as_str(), tool_calls) {
        ("stop", None) if !matches!(native, Some("MAX_TOKENS" | "max_tokens" | "SAFETY" | "RECITATION" | "CONTENT_FILTER" | "content_filter")) => {
            let answer = match msg.content {
                Some(content) if !content.trim().is_empty() => content,
                _ => refusal.clone().ok_or("tool_answer")?,
            };
            if answer.trim().is_empty() || answer.contains('\0') || answer.len() > 256 * 1024 {
                return Err("tool_answer");
            }
            Some(answer)
        }
        ("content_filter", None) if refusal.is_some() => {
            let answer = refusal.clone().ok_or("tool_answer")?;
            if answer.contains('\0') || answer.len() > 256 * 1024 {
                return Err("tool_answer");
            }
            Some(answer)
        }
        ("stop" | "tool_calls", Some(batch))
            if matches!(
                native,
                None | Some("STOP" | "stop" | "end_turn" | "tool_calls" | "tool_use" | "function_call")
            ) =>
        {
            if refusal.is_some() {
                return Err("tool_refusal");
            }
            // Some OpenAI-compatible providers include a short assistant
            // preamble alongside tool calls. It is retained only in the
            // assistant replay projection and is never surfaced as the final
            // answer; the tool calls remain the only executable proposal.
            if let Some(content) = assistant["content"].as_str() {
                if content.len() > 16 * 1024 || content.contains('\0') {
                    return Err("tool_preamble");
                }
            }
            if !(1..=128).contains(&batch.len()) {
                return Err("tool_proposal");
            }
            let mut ids = HashSet::new();
            let mut replay = Vec::new();
            for Object(call) in batch {
                let extra_content = call.extra_content.clone();
                let Object(Function { name, arguments }) = call.function;
                if call.kind != "function"
                    || !wire_id(&call.id, 128)
                    || !ids.insert(call.id.clone())
                {
                    return Err("tool_proposal");
                }
                let (alias, id) = allowed
                    .iter()
                    .find(|(alias, _)| alias == &name)
                    .or_else(|| allowed.iter().find(|(_, id)| id == &name))
                    .ok_or("tool_unknown")?;
                let mut parser = serde_json::Deserializer::from_str(&arguments);
                (&mut parser)
                    .deserialize_map(Unique)
                    .and_then(|_| parser.end())
                    .map_err(|_| "tool_arguments")?;
                let mut replay_call = json!({"id":call.id,"type":"function","function":{"name":alias,"arguments":arguments}});
                if let Some(extra) = extra_content {
                    if !extra.is_null() {
                        if serde_json::to_vec(&extra).map_or(true, |v| v.len() > 64 * 1024) {
                            return Err("tool_replay_metadata");
                        }
                        replay_call["extra_content"] = extra;
                    }
                }
                replay.push(replay_call);
                calls.push((call.id, id.clone(), arguments));
            }
            assistant["tool_calls"] = Value::Array(replay);
            if let Some(details) = reasoning_details {
                if !details.is_null() {
                    if serde_json::to_vec(&details).map_or(true, |v| v.len() > 64 * 1024) {
                        return Err("tool_replay_metadata");
                    }
                    assistant["reasoning_details"] = details;
                }
            }
            if let Some(content) = reasoning_content {
                if !content.is_null() {
                    if serde_json::to_vec(&content).map_or(true, |v| v.len() > 64 * 1024) {
                        return Err("tool_replay_metadata");
                    }
                    assistant["reasoning_content"] = content;
                }
            }
            None
        }
        _ => return Err("response_finish"),
    };
    Ok(Decoded {
        text,
        calls,
        assistant,
        input,
        output,
        cached_input,
        reasoning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const MODEL: &str = "fixture";
    fn fixture() -> Value {
        json!({"model":MODEL,"object":"chat.completion","id":"chatcmpl-1","created":123,
            "choices":[{"index":0,"finish_reason":"tool_calls","logprobs":null,
                "message":{"role":"assistant","content":null,"refusal":null,"annotations":[],
                    "tool_calls":[{"id":"call-1","type":"function","function":{"name":"read_file","arguments":"{}"}}]}}]})
    }
    fn allowed() -> Vec<(String, String)> {
        vec![("read_file".into(), "fs.read".into())]
    }
    fn parse(v: &Value) -> Result<Decoded, &'static str> {
        decode(v.to_string().as_bytes(), MODEL, &allowed())
    }
    #[test]
    fn dated_provider_model_alias_is_accepted() {
        let mut v = fixture();
        v["model"] = json!("fixture-2026-12-24");
        assert!(parse(&v).is_ok());
        v["model"] = json!("fixture-other");
        assert_eq!(parse(&v).err(), Some("response_model"));
    }

    #[test]
    fn exact_calls_order_and_native_replay() {
        let mut v = fixture();
        let args = r#" { "items": [true, null, 1.20e-1, -1, "\u0078"] } "#;
        let msg = &mut v["choices"][0]["message"];
        msg["reasoning"] = json!("discard");
        msg["content"] = json!("");
        let mut second = msg["tool_calls"][0].clone();
        second["id"] = json!("call_2");
        second["function"]["arguments"] = json!(args);
        msg["tool_calls"].as_array_mut().unwrap().push(second);
        let d = parse(&v).unwrap();
        assert_eq!(d.text, None);
        assert_eq!((d.input, d.output), (None, None));
        assert_eq!(
            d.calls,
            vec![
                ("call-1".into(), "fs.read".into(), "{}".into()),
                ("call_2".into(), "fs.read".into(), args.into())
            ]
        );
        assert_eq!(
            d.assistant,
            json!({"role":"assistant","content":"","tool_calls":v["choices"][0]["message"]["tool_calls"]})
        );
    }
    #[test]
    fn openrouter_gemini_tool_call_native_stop_and_replay_metadata() {
        let mut v = fixture();
        v["choices"][0]["native_finish_reason"] = json!("STOP");
        v["choices"][0]["message"]["reasoning_details"] = json!([
            {"type":"reasoning.encrypted","data":"opaque","format":"google-gemini-v1","id":"call-1","index":0}
        ]);
        v["choices"][0]["message"]["tool_calls"][0]["extra_content"] =
            json!({"google":{"thought_signature":"sig"}});
        let d = parse(&v).unwrap();
        assert_eq!(d.calls.len(), 1);
        assert!(d.text.is_none());
        assert_eq!(d.assistant["reasoning_details"][0]["data"], "opaque");
        assert_eq!(
            d.assistant["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
            "sig"
        );
    }
    #[test]
    fn openrouter_gemini_tool_call_rejects_max_tokens_native() {
        let mut v = fixture();
        v["choices"][0]["native_finish_reason"] = json!("MAX_TOKENS");
        assert_eq!(parse(&v).err(), Some("response_finish"));
    }
    #[test]
    fn unknown_provider_metadata_is_ignored() {
        let mut v = fixture();
        v["provider"] = json!("Google");
        v["choices"][0]["message"]["provider_metadata"] = json!({"x":1});
        v["choices"][0]["message"]["tool_calls"][0]["provider_metadata"] = json!({"y":2});
        assert!(parse(&v).is_ok());
    }
    #[test]
    fn refusal_text_is_surfaced_when_content_missing() {
        let mut v = fixture();
        v["choices"][0] = json!({"index":0,"finish_reason":"stop",
            "message":{"role":"assistant","content":null,"refusal":"I can't help with that."}});
        let d = parse(&v).unwrap();
        assert_eq!(d.text.as_deref(), Some("I can't help with that."));
        v["choices"][0]["finish_reason"] = json!("content_filter");
        assert_eq!(parse(&v).unwrap().text.as_deref(), Some("I can't help with that."));
    }
    #[test]
    fn tool_call_with_refusal_is_rejected() {
        let mut v = fixture();
        v["choices"][0]["message"]["refusal"] = json!("no");
        assert_eq!(parse(&v).err(), Some("tool_refusal"));
    }
    #[test]
    fn actual_tool_id_is_accepted_and_replayed_as_alias() {
        let mut v = fixture();
        v["choices"][0]["message"]["tool_calls"][0]["function"]["name"] = json!("fs.read");
        let d = parse(&v).unwrap();
        assert_eq!(d.calls, vec![("call-1".into(), "fs.read".into(), "{}".into())]);
        assert_eq!(
            d.assistant["tool_calls"][0]["function"]["name"],
            json!("read_file")
        );
    }
    #[test]
    fn final_text_discards_private_fields_and_preserves_usage() {
        let mut v = fixture();
        v["choices"][0] = json!({"index":0,"finish_reason":"stop","native_finish_reason":"STOP",
            "message":{"role":"assistant","content":"résultat","thinking":"private","reasoning_content":"private"}});
        v["provider"] = json!("example");
        v["usage"] = json!({"prompt_tokens":9,"completion_tokens":4,"total_tokens":13,
            "prompt_tokens_details":{"cached_tokens":0},"completion_tokens_details":{"reasoning_tokens":2},
            "cost":0.001,"is_byok":false,"cost_details":{"upstream_inference_cost":null}});
        let d = parse(&v).unwrap();
        assert_eq!(d.text.as_deref(), Some("résultat"));
        assert!(d.calls.is_empty());
        assert_eq!((d.input, d.output), (Some(9), Some(4)));
        assert_eq!(
            d.assistant,
            json!({"role":"assistant","content":"résultat"})
        );
        for bad in [
            json!(""),
            json!(" \n"),
            json!("bad\0"),
            json!([{"text":"answer"}]),
            Value::Null,
        ] {
            v["choices"][0]["message"]["content"] = bad;
            assert!(parse(&v).is_err());
        }
    }
    #[test]
    fn reject_ambiguous_or_partial_results() {
        for reason in [
            "length",
            "function_call",
            "content_filter",
            "error",
            "",
        ] {
            let mut v = fixture();
            v["choices"][0]["finish_reason"] = json!(reason);
            assert!(parse(&v).is_err());
        }
        for (pointer, bad) in [
            ("/model", json!("wrong")),
            ("/object", json!("chat.completion.chunk")),
            ("/choices/0/index", json!(1)),
            ("/choices/0/message/role", json!("user")),
            ("/choices/0/message/refusal", json!("no")),
            ("/choices/0/message/tool_calls/0/id", json!("bad id")),
            ("/choices/0/message/tool_calls/0/type", json!("custom")),
            (
                "/choices/0/message/tool_calls/0/function/name",
                json!("fs.write"),
            ),
            (
                "/choices/0/message/tool_calls/0/function",
                json!(["read_file", "{}"]),
            ),
        ] {
            let mut v = fixture();
            *v.pointer_mut(pointer).unwrap() = bad;
            assert!(parse(&v).is_err(), "{pointer}");
        }
        let mut v = fixture();
        let choices = v["choices"].as_array_mut().unwrap();
        choices.push(choices[0].clone());
        assert!(parse(&v).is_err());
    }
    #[test]
    fn tool_calls_accept_bounded_preamble_and_reject_unsafe_preamble() {
        let mut v = fixture();
        v["choices"][0]["message"]["content"] = json!("I will read the file.");
        let d = parse(&v).unwrap();
        assert_eq!(d.text, None);
        assert_eq!(d.calls.len(), 1);
        assert_eq!(d.assistant["content"], "I will read the file.");
        for bad in [json!("bad\0preamble"), json!("x".repeat(16 * 1024 + 1))] {
            let mut v = fixture();
            v["choices"][0]["message"]["content"] = bad;
            assert!(parse(&v).is_err());
        }
    }
    #[test]
    fn reject_unsupported_extensions_and_errors() {
        for (path, key, value) in [
            ("", "error", json!({})),
            ("/choices/0", "error", json!({})),
            ("/choices/0", "native_finish_reason", json!("MAX_TOKENS")),

            ("", "usage", json!({"prompt_tokens":-1})),
        ] {
            let mut v = fixture();
            v.pointer_mut(path).unwrap()[key] = value;
            assert!(parse(&v).is_err(), "{key}");
        }
    }
    #[test]
    fn reject_duplicate_keys_and_invalid_argument_objects() {
        let wire = fixture().to_string();
        for key in ["model", "index", "refusal", "id", "name", "arguments"] {
            let needle = format!("\"{key}\":");
            let invalid = wire.replace(&needle, &format!("{needle}null,{needle}"));
            assert!(decode(invalid.as_bytes(), MODEL, &allowed()).is_err());
        }
        for raw in ["null", "[]", "{} {}", "{", r#"{"x":[{"a":1,"\u0061":2}]}"#] {
            let mut v = fixture();
            v["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] = json!(raw);
            assert!(parse(&v).is_err());
        }
    }
    #[test]
    fn reject_duplicate_call_ids_and_registry_collisions() {
        let mut v = fixture();
        let wire = v.to_string();
        let list = v["choices"][0]["message"]["tool_calls"]
            .as_array_mut()
            .unwrap();
        list.push(list[0].clone());
        assert!(parse(&v).is_err());
        for pair in [("read_file", "fs.write"), ("other", "fs.read")] {
            let mut registry = allowed();
            registry.push((pair.0.into(), pair.1.into()));
            assert!(decode(wire.as_bytes(), MODEL, &registry).is_err());
        }
        assert!(decode(wire.as_bytes(), MODEL, &[]).is_err());
    }
}
