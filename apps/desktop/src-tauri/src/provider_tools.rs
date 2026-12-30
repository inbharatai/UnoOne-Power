//! Read-only provider tools for the tool-enabled agent lanes (owner directive
//! 2026-10-15: the agent must be able to actually read the person's mail and
//! calendar, not just the Settings surface — "no half measures").
//!
//! These tools reach the SAME native provider store the Settings → Connectors
//! lane owns: one account, one token pair, the same declared Google endpoints.
//! OAuth tokens never enter a prompt or a report — output is key-shape
//! redacted through `assistant::redact_key_shapes` and bound to 64 KiB. The
//! vault mutex IS the session guard: it is held across the provider IO
//! exactly like `assistant::connector_sweep` and the `providers.rs` read
//! lane, so an emergency vault lock must wait for this critical section and
//! tokens cannot outlive it.
//!
//! NO tool on this path mutates the account. Writes (send / reply / schedule)
//! keep their guardian-reviewed Prepare/Commit flow in Settings (P7 —
//! human-permissioned). Every tool requires the Network capability, so
//! exposure follows the lane's granted capability set automatically: the
//! personal (Model-only) mode never shows them, the full-access lane does.
//! Unconfigured / disconnected / locked-vault states return HONEST TEXT
//! ("connect from Settings"), not a broken-looking failure.
use crate::assistant::{clip, redact_key_shapes};
use inbharat_harness_core::{
    Capability, CapabilitySet, ConfirmationMode, Determinism, ErrorCode, ExecutionLevel, Failure,
    FailureClass, HarnessResult, SideEffect, Tool, ToolArguments, ToolContext, ToolManifest,
    ToolOutput, Value,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use unoone_personal_provider_adapters as adapters;
use unoone_personal_provider_adapters::{google::Google, oauth, store};
use unoone_vault_core::Vault;

const MAX_PROVIDER_OUTPUT: usize = 64 * 1024;

/// The Google adapter requests both read scopes together. Do not silently
/// reuse an older write-capable grant in an unattended or model-facing lane.
/// This validates scope only; it is NOT consent to activate a connector.
pub(crate) fn require_read_only(scopes: &[String]) -> Result<(), String> {
    if scopes.len() != adapters::SCOPES_READ.len()
        || !adapters::SCOPES_READ
            .iter()
            .all(|expected| scopes.iter().any(|s| s.as_str() == *expected))
    {
        return Err("A dedicated read-only Google connection is required.".into());
    }
    Ok(())
}

/// Same provider session recipe every provider lane uses, extracted so the
/// tool body stays readable: load the connector store, refresh tokens, call
/// one Google read. `check_session` semantics here mirror connector_sweep —
/// the vault mutex is held across the whole call, so no lock can race the
/// tokens mid-read.
fn provider_read(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    arguments: &ToolArguments,
    kind: ReadKind,
) -> Result<String, String> {
    let mut guard = vault_arc
        .lock()
        .map_err(|e| format!("Vault mutex poisoned: {e}"))?;
    let vault = guard
        .as_mut()
        .filter(|vault| vault.master_key().is_some())
        .ok_or("vault locked; mail and calendar reads are paused until the vault is unlocked")?;
    let mut local = store::load(vault)?;
    if local.config.is_none() {
        return Err(
            "UNCONFIGURED: no native account client is set up — open Settings → Connectors and personal to configure Google access (read-only)"
                .to_owned(),
        );
    }
    if local.tokens.is_none() {
        return Err(
            "DISCONNECTED: no Google account is connected — use Settings → Connectors and personal → Connect once; the agent never asks for passwords"
                .to_owned(),
        );
    }
    require_read_only(
        local
            .tokens
            .as_ref()
            .ok_or("Account disconnected")?
            .scopes(),
    )?;
    let check_session = || -> Result<(), String> { Ok(()) };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Provider worker unavailable".to_string())?;

    let arg_str = |key: &str, max: usize, default: &str| -> String {
        clip(
            arguments
                .get(key)
                .and_then(Value::as_str)
                .filter(|s: &&str| !s.trim().is_empty())
                .unwrap_or(default),
            max,
        )
    };
    let arg_opt = |key: &str, max: usize| -> Option<String> {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map(|s: &str| clip(s, max))
            .filter(|s| !s.trim().is_empty())
    };
    let read = rt.block_on(async {
        oauth::refresh(
            local.config.as_ref().ok_or("UNCONFIGURED")?,
            local.tokens.as_mut().ok_or("Connect account first")?,
            adapters::now_ms(),
        )
        .await?;
        let refreshed = local.tokens.as_ref().ok_or("Account disconnected")?;
        require_read_only(refreshed.scopes())?;
        let google = Google::new(refreshed)?.with_session_guard(&check_session);
        match kind {
            ReadKind::GmailSearch => {
                let query = clip(
                    arguments
                        .get("query")
                        .and_then(Value::as_str)
                        .filter(|q| !q.trim().is_empty())
                        .ok_or("mail.search requires a query")?,
                    512,
                );
                let folder = arg_str("folder", 128, "INBOX");
                google
                    .search(&folder, &query, arg_opt("page", 128).as_deref())
                    .await
            }
            ReadKind::GmailMessage => {
                let id = clip(
                    arguments
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|v| !v.trim().is_empty())
                        .ok_or("mail.message requires an id")?,
                    256,
                );
                let folder = arg_str("folder", 128, "INBOX");
                google.message(&folder, &id).await
            }
            ReadKind::GmailThread => {
                let id = clip(
                    arguments
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|v| !v.trim().is_empty())
                        .ok_or("mail.thread requires an id")?,
                    256,
                );
                let folder = arg_str("folder", 128, "INBOX");
                google.thread(&folder, &id).await
            }
            ReadKind::GmailLabels => google.labels().await,
            ReadKind::CalendarList => google.calendars(arg_opt("page", 128).as_deref()).await,
            ReadKind::CalendarEvents => {
                let calendar = arg_str("calendar", 128, "primary");
                // Bounded default window: now → now+7d, the same horizon the
                // background sweep reads.
                let (start, end) = match (arg_opt("start", 64), arg_opt("end", 64)) {
                    (Some(start), Some(end)) => (start, end),
                    _ => {
                        let s = chrono::Utc::now();
                        let e = s + chrono::Duration::days(7);
                        (s.to_rfc3339(), e.to_rfc3339())
                    }
                };
                google
                    .events(&calendar, &start, &end, arg_opt("page", 128).as_deref())
                    .await
            }
            ReadKind::CalendarFreeBusy => {
                let calendar = arg_str("calendar", 128, "primary");
                let start = arg_opt("start", 64).ok_or("calendar.free_busy requires start")?;
                let end = arg_opt("end", 64).ok_or("calendar.free_busy requires end")?;
                google.free_busy(&calendar, &start, &end).await
            }
        }
    });
    // Persist the (possibly refreshed) tokens regardless of read outcome —
    // same as every other provider lane.
    store::save(vault, &local).map_err(|e| format!("Connector store save failed: {}", e))?;
    let data = read.map_err(|e| format!("Provider read failed: {}", clip(&e, 400)))?;
    let pretty = serde_json::to_string_pretty(&data)
        .unwrap_or_else(|_| "{\"result\":\"unreadable\"}".to_owned());
    Ok(
        unoone_text::truncate_bytes_with_notice(&redact_key_shapes(&pretty), MAX_PROVIDER_OUTPUT)
            .to_string(),
    )
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ReadKind {
    /// Gmail search (bounded), default folder INBOX.
    GmailSearch,
    /// One Gmail message by provider id, folder-scoped.
    GmailMessage,
    /// One Gmail thread by provider id, folder-scoped.
    GmailThread,
    /// Gmail label/folder census.
    GmailLabels,
    /// Calendar list census.
    CalendarList,
    /// Calendar events in a bounded RFC3339 window (default: next 7 days).
    CalendarEvents,
    /// Calendar free/busy over a bounded window.
    CalendarFreeBusy,
}

pub(crate) struct ProviderReadTool {
    manifest: ToolManifest,
    kind: ReadKind,
    vault: Arc<Mutex<Option<Vault>>>,
}

impl ProviderReadTool {
    pub(crate) fn new(kind: ReadKind, vault: Arc<Mutex<Option<Vault>>>) -> Self {
        let (id, description, input_schema) = match kind {
            ReadKind::GmailSearch => (
                "mail.search",
                "Search the connected mailbox read-only (Gmail). Default folder INBOX; a query like 'is:unread' or 'from:example.com'. Honest empty result when nothing matches; tells you to connect an account from Settings when none is connected.",
                r#"{"type":"object","properties":{"query":{"type":"string"},"folder":{"type":"string"},"page":{"type":"string"}},"required":["query"],"additionalProperties":false}"#,
            ),
            ReadKind::GmailMessage => (
                "mail.message",
                "Read ONE message from the connected mailbox by its provider id (mail.search returns these). Header, snippet and attachment metadata; read-only.",
                r#"{"type":"object","properties":{"id":{"type":"string"},"folder":{"type":"string"}},"required":["id"],"additionalProperties":false}"#,
            ),
            ReadKind::GmailThread => (
                "mail.thread",
                "Read one conversation THREAD from the connected mailbox by its thread id; read-only.",
                r#"{"type":"object","properties":{"id":{"type":"string"},"folder":{"type":"string"}},"required":["id"],"additionalProperties":false}"#,
            ),
            ReadKind::GmailLabels => (
                "mail.labels",
                "List the folders/labels of the connected mailbox; read-only.",
                r#"{"type":"object","properties":{},"additionalProperties":false}"#,
            ),
            ReadKind::CalendarList => (
                "calendar.list",
                "List the calendars of the connected Google account; read-only.",
                r#"{"type":"object","properties":{"page":{"type":"string"}},"additionalProperties":false}"#,
            ),
            ReadKind::CalendarEvents => (
                "calendar.events",
                "Read calendar events in a bounded RFC3339 window (default: now → now+7 days, calendar 'primary'). Read-only; changes to events stay in Settings.",
                r#"{"type":"object","properties":{"calendar":{"type":"string"},"start":{"type":"string"},"end":{"type":"string"},"page":{"type":"string"}},"additionalProperties":false}"#,
            ),
            ReadKind::CalendarFreeBusy => (
                "calendar.free_busy",
                "Read free/busy blocks of a connected calendar over a bounded RFC3339 window (start and end required); read-only.",
                r#"{"type":"object","properties":{"calendar":{"type":"string"},"start":{"type":"string"},"end":{"type":"string"}},"required":["start","end"],"additionalProperties":false}"#,
            ),
        };
        Self {
            manifest: ToolManifest {
                id: id.to_owned(),
                version: "1.0.0".to_owned(),
                description: description.to_owned(),
                input_schema: input_schema.to_owned(),
                output_schema: r#"{"type":"string"}"#.to_owned(),
                required_capabilities: CapabilitySet::from_slice(&[Capability::Network]),
                supported_levels: vec![ExecutionLevel::L1, ExecutionLevel::L2, ExecutionLevel::L3],
                determinism: Determinism::Idempotent,
                side_effect: SideEffect::Read,
                confirmation: ConfirmationMode::Always,
                concurrency_safe: false,
                default_timeout: Duration::from_secs(90),
                max_output_bytes: MAX_PROVIDER_OUTPUT,
                verification: "provider-single-endpoint-read-v1".to_owned(),
                compensation: "none".to_owned(),
            },
            kind,
            vault,
        }
    }
}

impl Tool for ProviderReadTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &ToolArguments) -> HarnessResult<()> {
        let allowed: &[&str] = match self.kind {
            ReadKind::GmailSearch => &["query", "folder", "page"],
            ReadKind::GmailMessage | ReadKind::GmailThread => &["id", "folder"],
            ReadKind::GmailLabels => &[],
            ReadKind::CalendarList => &["page"],
            ReadKind::CalendarEvents => &["calendar", "start", "end", "page"],
            ReadKind::CalendarFreeBusy => &["calendar", "start", "end"],
        };
        if arguments.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err(Failure::invalid(
                self.manifest.id.as_str(),
                "tool call contains an unsupported argument",
            ));
        }
        match self.kind {
            ReadKind::GmailSearch => {
                let query = arguments.get("query").and_then(Value::as_str).unwrap_or("");
                if query.trim().is_empty() {
                    return Err(Failure::invalid(
                        "mail.search.query",
                        "query must be a non-empty string",
                    ));
                }
                if query.len() > 2048 {
                    return Err(Failure::invalid(
                        "mail.search.query",
                        "query must be at most 2048 bytes",
                    ));
                }
            }
            ReadKind::GmailMessage | ReadKind::GmailThread => {
                let id = arguments.get("id").and_then(Value::as_str).unwrap_or("");
                if id.trim().is_empty() || id.len() > 512 {
                    return Err(Failure::invalid(
                        self.manifest.id.as_str(),
                        "id must be a non-empty string up to 512 bytes",
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn execute(
        &self,
        arguments: &ToolArguments,
        context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        context.cancel.check("pai.provider_tool")?;
        // Tool bodies run on the harness's blocking worker, so the blocking
        // vault lock + network round trip below is the intended shape (the
        // same one connector_sweep uses, minus an extra hop).
        let text = match provider_read(&self.vault, arguments, self.kind) {
            Ok(text) => text,
            Err(message) if honest_state_message(&message) => message,
            Err(message) => {
                // Never echo raw provider errors at full width, and never let
                // credential-shaped substrings through them.
                let message = clip(&redact_key_shapes(&message), 400);
                return Err(Failure::new(
                    ErrorCode::ToolFailed,
                    FailureClass::Execution,
                    self.manifest.id.as_str(),
                    message,
                ));
            }
        };
        Ok(ToolOutput {
            value: Value::String(text.clone()),
            model_content: text,
            presentation: BTreeMap::from([("kind".to_owned(), "provider".to_owned())]),
        })
    }
}

/// Account-absent and vault-locked states are honest guidance, not failures:
/// the model should tell the person exactly what to do next.
fn honest_state_message(message: &str) -> bool {
    message.contains("UNCONFIGURED")
        || message.contains("DISCONNECTED")
        || message.contains("vault locked")
}

/// The seven read-only mail/calendar tools. Called for the tool-enabled agent
/// lane; the personal Model-only mode registers no tools, and capability
/// gating (Network required) keeps exposure consistent on every lane.
pub(crate) fn provider_read_tools(vault: Arc<Mutex<Option<Vault>>>) -> Vec<Arc<dyn Tool>> {
    [
        ReadKind::GmailSearch,
        ReadKind::GmailMessage,
        ReadKind::GmailThread,
        ReadKind::GmailLabels,
        ReadKind::CalendarList,
        ReadKind::CalendarEvents,
        ReadKind::CalendarFreeBusy,
    ]
    .into_iter()
    .map(|kind| Arc::new(ProviderReadTool::new(kind, Arc::clone(&vault))) as Arc<dyn Tool>)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(kind: ReadKind) -> ProviderReadTool {
        ProviderReadTool::new(kind, Arc::new(Mutex::new(None)))
    }

    fn string_args(pairs: &[(&str, &str)]) -> ToolArguments {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), Value::String((*value).to_owned())))
            .collect()
    }

    fn kinds() -> Vec<(ReadKind, &'static str)> {
        vec![
            (ReadKind::GmailSearch, "mail.search"),
            (ReadKind::GmailMessage, "mail.message"),
            (ReadKind::GmailThread, "mail.thread"),
            (ReadKind::GmailLabels, "mail.labels"),
            (ReadKind::CalendarList, "calendar.list"),
            (ReadKind::CalendarEvents, "calendar.events"),
            (ReadKind::CalendarFreeBusy, "calendar.free_busy"),
        ]
    }

    #[test]
    fn read_grant_must_be_exact_even_after_refresh() {
        let [mail, calendar] = adapters::SCOPES_READ.map(String::from);
        assert!(require_read_only(&[calendar.clone(), mail.clone()]).is_ok());
        assert!(require_read_only(&[]).is_err());
        assert!(require_read_only(&[mail.clone(), mail.clone()]).is_err());
        assert!(require_read_only(&[mail, calendar, "unexpected".into()]).is_err());
    }

    #[test]
    fn provider_manifests_validate_and_require_network() {
        for (kind, id) in kinds() {
            let manifest = tool(kind).manifest;
            assert!(matches!(manifest.confirmation, ConfirmationMode::Always));
            assert!(manifest.validate().is_ok(), "{id} manifest must validate");
            assert!(
                manifest.required_capabilities.contains(Capability::Network),
                "{id} must require the Network capability"
            );
            assert!(
                matches!(manifest.side_effect, SideEffect::Read),
                "{id} must be declared read-only"
            );
        }
    }

    #[test]
    fn provider_arguments_reject_unknown_and_empty_required() {
        let search = tool(ReadKind::GmailSearch);
        assert!(search
            .validate_arguments(&string_args(&[("query", "is:unread")]))
            .is_ok());
        assert!(search
            .validate_arguments(&string_args(&[
                ("query", "invoice"),
                ("folder", "INBOX"),
                ("page", "")
            ]))
            .is_ok());
        // Unknown argument never reaches the provider lane.
        assert!(search
            .validate_arguments(&string_args(&[("query", "x"), ("delete", "true")]))
            .is_err());
        // Empty/oversized query refused before any network use.
        assert!(search
            .validate_arguments(&string_args(&[("query", "   ")]))
            .is_err());
        assert!(search
            .validate_arguments(&string_args(&[("query", &"a".repeat(2100))]))
            .is_err());

        let message = tool(ReadKind::GmailMessage);
        assert!(message
            .validate_arguments(&string_args(&[("id", "abc123")]))
            .is_ok());
        assert!(message
            .validate_arguments(&string_args(&[("id", " ")]))
            .is_err());
        assert!(message
            .validate_arguments(&string_args(&[("id", &"x".repeat(520))]))
            .is_err());
        assert!(message.validate_arguments(&string_args(&[])).is_err());
    }

    #[test]
    fn provider_read_without_account_is_honest_text_not_failure() {
        // No vault at all (None): the tool says how to proceed instead of
        // erroring, mirroring the honest chips the panel and sweep show.
        let search = tool(ReadKind::GmailSearch);
        let cancel = inbharat_harness_core::CancellationToken::new();
        // The broker is never touched on the honest path; a plain Local
        // broker is the cheapest valid stand-in.
        let dir = std::env::temp_dir().join(format!(
            "unoone-provider-tools-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp workspace");
        let filesystem = inbharat_harness_core::RootedFs::new(&dir).expect("fence temp workspace");
        let broker = inbharat_harness_core::LocalExecutionBroker::new(
            filesystem,
            std::iter::empty::<String>(),
        );
        let context = ToolContext {
            actor: "test",
            level: ExecutionLevel::L2,
            execution: &broker,
            cancel: &cancel,
        };
        let output = search
            .execute(&string_args(&[("query", "is:unread")]), &context)
            .expect("an account-less read is honest text, not a failure");
        let text = match output.value {
            Value::String(text) => text,
            _ => panic!("provider honest output must be a string"),
        };
        assert!(
            text.contains("vault locked") || text.contains("UNCONFIGURED"),
            "honest text must name the blocker: {text}"
        );
        assert!(!text.to_lowercase().contains("token"), "never names tokens");
    }
}
