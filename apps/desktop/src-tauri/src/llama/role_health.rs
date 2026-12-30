//! Additional checks for automatic local children, never an admission path.
//! Both initial and resident checks run *after* normal hash/identity policy.
use super::ServerIdentity;
use serde_json::Value;
use std::time::Duration;

// Use exactly the canonical cache basename on both drive and cache launches.
// This is a wire identifier only: inventory, capabilities and admission still
// use the actual model path. No path, role, port or secret in the alias.
pub(super) fn alias(digest: &str) -> Result<String, String> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("Invalid automatic model digest".into());
    }
    Ok(format!("{}.gguf", digest.to_ascii_lowercase()))
}

fn validate(
    expected: &str,
    grant: u32,
    health: &Value,
    models: &Value,
    props: &Value,
) -> Result<(), String> {
    if health.get("status").and_then(Value::as_str) != Some("ok") {
        return Err("Automatic model is not healthy".into());
    }
    let Some([model]) = models
        .get("data")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return Err("Expected exactly one automatic serving model".into());
    };
    if model.get("id").and_then(Value::as_str) != Some(expected) {
        return Err("Automatic serving model alias changed".into());
    }
    // n_ctx_train and the requested -c are not evidence of a per-slot grant.
    let actual = props
        .pointer("/default_generation_settings/n_ctx")
        .and_then(Value::as_u64);
    if grant == 0 || actual != Some(u64::from(grant)) {
        return Err("Live automatic model context differs from its admitted grant".into());
    }
    Ok(())
}

pub(super) async fn verify(identity: &ServerIdentity, grant: u32, key: &str) -> Result<(), String> {
    let expected = alias(&identity.model_sha256)?;
    if key.trim().is_empty() || identity.port == 0 || identity.model_id != expected || grant == 0 {
        return Err("Invalid automatic model binding".into());
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|_| "Automatic model client initialization failed")?;
    let read = |route: &'static str| {
        let request = client
            .get(format!("http://127.0.0.1:{}{route}", identity.port))
            .bearer_auth(key);
        async move {
            let response = request
                .send()
                .await
                .map_err(|_| "Automatic model probe failed")?;
            if response.status() != reqwest::StatusCode::OK {
                return Err("Automatic model probe rejected");
            }
            response
                .json::<Value>()
                .await
                .map_err(|_| "Malformed automatic model reply")
        }
    };
    let health = read("/health").await?;
    let models = read("/v1/models").await?;
    let props = read("/props").await?;
    validate(&expected, grant, &health, &models, &props)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_alias_is_stable_and_registry_safe() {
        let id = alias(&"Af".repeat(32)).unwrap();
        assert_eq!(id, format!("{}.gguf", "af".repeat(32)));
        assert_ne!(id, alias(&"ab".repeat(32)).unwrap());
        assert!(alias(&"ab".repeat(31)).is_err());
        assert!(alias(&"zz".repeat(32)).is_err());
    }

    #[test]
    fn requires_one_exact_model_and_ok_status() {
        let health = json!({"status":"ok"});
        let models = json!({"data":[{"id":"abc"}]});
        let props = json!({"default_generation_settings":{"n_ctx":8192}});
        assert!(validate("abc", 8192, &health, &models, &props).is_ok());
        for bad in [
            json!({}),
            json!({"status":"loading"}),
            json!({"status":true}),
        ] {
            assert!(validate("abc", 8192, &bad, &models, &props).is_err());
        }
        for data in [
            json!([]),
            json!([{}]),
            json!([{"id":""}]),
            json!([{"id":"other"}]),
            json!([{"id":"abc"},{"id":"abc"}]),
        ] {
            assert!(validate("abc", 8192, &health, &json!({"data":data}), &props).is_err());
        }
    }

    #[test]
    fn runtime_context_must_be_exact_positive_integer() {
        let health = json!({"status":"ok"});
        let models = json!({"data":[{"id":"abc"}]});
        for ctx in [
            json!(null),
            json!(0),
            json!(-1),
            json!(4096),
            json!(16384),
            json!(8192.0),
            json!("8192"),
            json!(4294975488_u64),
        ] {
            let props = json!({"default_generation_settings":{"n_ctx":ctx}});
            assert!(validate("abc", 8192, &health, &models, &props).is_err());
            assert!(validate("abc", 0, &health, &models, &props).is_err());
        }
        assert!(validate("abc", 8192, &health, &models, &json!({"n_ctx_train":8192})).is_err());
    }
}
