//! Provider control state only. Writers take the shared Vault transaction lock
//! before loading state. No transcript, task copy, plaintext index or sync API.
use crate::smartbridge_transport::{self as wire, Target};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};
use unoone_vault_core::{crypto as c, Record, RecordType, Vault};
#[path = "smartbridge_tariff.rs"]
pub(crate) mod tariff;
pub type Shared = Arc<Mutex<Option<Vault>>>;
pub const ID: &str = "9532fefd-63d1-4f42-99ef-4d62aadfdd79";
const DOMAIN: &str = "unoone.power.smartbridge.private.v2";
const LIMIT: u64 = 1_000_000_000;
// Hard ceilings for the manual BYOK lane. They are not dollar limits.
pub(crate) const MANUAL_MAX_INPUT_BYTES: u32 = wire::CLOUD_INPUT as u32;
pub(crate) const MANUAL_MAX_INPUT_TOKENS: u32 = 131072;
pub(crate) const MANUAL_MAX_OUTPUT_TOKENS: u32 = wire::CLOUD_TOKENS;
pub type R<T> = Result<T, String>;
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    #[default]
    AskFirst,
    Auto,
}
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Local,
    Cloud,
    Hybrid,
}
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq, Debug, Default, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Groq,
    Openrouter,
    Mistral,
    Ollama,
    Lmstudio,
    #[serde(rename = "ollama_cloud")]
    OllamaCloud,
    Sarvam,
}
impl Provider {
    pub fn target(self) -> Target {
        match self {
            Self::Groq => Target::Groq,
            Self::Openrouter => Target::OpenRouter,
            Self::Mistral => Target::Mistral,
            Self::OllamaCloud => Target::OllamaCloud,
            Self::Ollama => Target::OllamaLocal,
            Self::Lmstudio => Target::LmStudioLocal,
            Self::Sarvam => Target::Sarvam,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Groq => "groq",
            Self::Openrouter => "openrouter",
            Self::Mistral => "mistral",
            Self::OllamaCloud => "ollama_cloud",
            Self::Ollama => "ollama-local",
            Self::Lmstudio => "lmstudio-local",
            Self::Sarvam => "sarvam",
        }
    }
    pub(crate) fn chat_cloud(self) -> bool {
        matches!(
            self,
            Self::Openrouter | Self::OllamaCloud | Self::Sarvam
        )
    }
    pub fn needs_key(self) -> bool {
        !self.is_local()
    }
    pub fn is_local(self) -> bool {
        matches!(self, Self::Ollama | Self::Lmstudio)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub provider: Provider,
    pub model: String,
}
#[derive(Clone, Serialize)]
pub struct Rate {
    pub provider: Provider,
    pub model: String,
    pub configured: bool,
    pub brief_micro: u64,
    pub standard_micro: u64,
    pub task_micro: u64,
    pub expires: u64,
}
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Request {
    View,
    #[serde(rename = "provider_defaults")]
    ProviderDefaults {
        expected_revision: u64,
    },
    #[serde(rename = "cloud_limits")]
    CloudLimits {
        expected_revision: u64,
        limits: DirectLimits,
    },
    Configure {
        mode: Mode,
        #[serde(default)]
        permission: Permission,
        provider: Provider,
        model: String,
        authorized: bool,
        limit_micro: u64,
        #[serde(default)]
        assist_extended: bool,
        #[serde(default)]
        assist_workflows: bool,
        #[serde(default)]
        additional: Vec<Profile>,
    },
    #[serde(rename = "use_in_chat")]
    UseInChat {
        mode: Mode,
        provider: Provider,
        model: String,
        listing_id: String,
        #[serde(default)]
        auto_handoff: bool,
        #[serde(default)]
        tool_support: Option<bool>,
        acknowledge_uncertain: bool,
    },
    #[serde(rename = "manual_unpriced")]
    ManualUnpriced {
        expected_revision: u64,
        provider: Provider,
        model: String,
        authorized: bool,
        input_bytes_limit: u32,
        input_token_limit: u32,
        output_token_limit: u32,
        request_limit: u32,
        acknowledge_uncertain: bool,
    },
    Revoke {
        provider: Provider,
    },
    Connect {
        provider: Provider,
        // No selection until discovery. A supplied ID still requires validation.
        model: Option<String>,
    },
}
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DirectLimits {
    pub input_bytes: u32,
    pub output_tokens: u32,
    pub manual_input_tokens: u32,
}
#[derive(Serialize, Clone)]
pub struct View {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_snapshot: Option<String>,
    pub direct_limits: Option<DirectLimits>,
    pub mode: Mode,
    pub permission: Permission,
    pub provider: Provider,
    pub model: String,
    pub configured: bool,
    pub authorized: bool,
    // Legacy reconciliation data is not provider billing. Never publish it as usage.
    #[serde(skip_serializing)]
    pub limit_micro: u64,
    #[serde(skip_serializing)]
    pub held_micro: u64,
    #[serde(skip_serializing)]
    pub spent_micro: u64,
    pub dispatch_enabled: bool,
    /// Separate fixed-provider BYOK authorization. It does not mean a price cap.
    pub manual_unpriced_authorized: bool,
    pub auto_handoff: bool,
    pub tool_support: Option<bool>,
    pub manual_input_bytes_limit: u32,
    pub manual_input_token_limit: u32,
    pub manual_output_token_limit: u32,
    pub continuous_byok: bool,
    pub manual_requests_used: u64,
    pub manual_input_tokens_used: u64,
    pub manual_output_tokens_used: u64,
    pub manual_usage_unknown_requests: u64,
    pub manual_unsettled: u32,
    pub manual_uncertain_unacknowledged: u32,
    pub manual_unsettled_selected: u32,
    pub manual_uncertain_selected: u32,
    pub assist_extended: bool,
    pub assist_workflows: bool,
    pub additional: Vec<Profile>,
    #[serde(skip_serializing)]
    pub catalog: Vec<Rate>,
    pub connected: Vec<Provider>,
    pub native_setup: bool,
    pub revision: u64,
    #[serde(skip)]
    pub vault_id: String,
}
// Preflight only. Never use this for priced dispatch, reservations or consent.
// The gateway must still bind the exact text, recheck the ledger and ask once.
pub(crate) fn manual_cloud_candidate(v: &View, text: &str) -> bool {
    v.mode == Mode::Cloud
        && v.manual_unpriced_authorized
        && !v.authorized
        && v.permission == Permission::AskFirst
        && v.provider.chat_cloud()
        && v.configured
        && v.connected.contains(&v.provider)
        && wire::model_id(&v.model)
        && !v.assist_extended
        && !v.assist_workflows
        && v.additional.is_empty()
        && v.manual_uncertain_selected == 0
        && v.manual_unsettled_selected == 0
        && text.len() <= v.manual_input_bytes_limit as usize
        && !text.trim().is_empty()
}

pub(crate) fn manual_byok_auto_scope(v: &View) -> bool {
    manual_selected_scope(v) && (v.mode == Mode::Cloud || v.auto_handoff)
}

// An explicitly reviewed image is a one-time action. Turning automatic
// handoff off never enables a silent image request or disables manual review.
#[cfg(feature = "smartbridge")]
pub(crate) fn manual_image_scope(v: &View) -> bool {
    manual_selected_scope(v) && v.provider == Provider::Openrouter
        && v.manual_unsettled_selected == 0
        && v.manual_output_token_limit == 0
}

fn manual_selected_scope(v: &View) -> bool {
    v.manual_unpriced_authorized
        && !v.authorized
        && v.permission == Permission::AskFirst
        && v.provider.chat_cloud()
        && v.configured
        && v.connected.contains(&v.provider)
        && wire::model_id(&v.model)
        && v.manual_uncertain_selected == 0
        && v.additional.is_empty()
        && !v.assist_extended
        && !v.assist_workflows
        && matches!(v.mode, Mode::Cloud | Mode::Hybrid)
}

fn valid_manual_caps(
    input_bytes: u32,
    input_tokens: u32,
    output_tokens: u32,
    _legacy_requests: u32,
) -> bool {
    (1..=MANUAL_MAX_INPUT_BYTES).contains(&input_bytes)
        && (1..=MANUAL_MAX_INPUT_TOKENS).contains(&input_tokens)
        && (1..=MANUAL_MAX_OUTPUT_TOKENS).contains(&output_tokens)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    task: String,
    provider: Provider,
    model: String,
    amount: u64,
    settled: bool,
    // Settled inference is NOT a verified local effect. Retain this fence
    // through cancellation, malformed replies and interrupted writes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pending_effect: bool,
    revision: u64,
    body: String,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ManualCaps {
    pub input_bytes_limit: u32,
    pub input_token_limit: u32,
    pub output_token_limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_limit: Option<u32>, // legacy receipt only
    pub requests_used: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManualLine {
    task: String,
    provider: Provider,
    model: String,
    body: String,
    revision: u64,
    generation: u64,
    caps: ManualCaps,
    // Exact output ceiling shown for this individual reviewed request. This
    // is distinct from the owner's reusable per-request maximum above.
    #[serde(default)]
    request_output_limit: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    provider_default: bool,
    settled: bool,
    uncertain: bool,
    // Historical uncertainty remains true, including after charge review.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    charge_reviewed: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    not_dispatched: bool,
    // Present only for the native typed lane. None is legacy/unknown and
    // must never be inferred unsent. The digest identifies the exact worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    typed_entry: Option<TypedEntry>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TypedEntry { conversation: String, may_have_entered: bool }
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_limits: Option<DirectLimits>,
    #[serde(default)]
    permission: Permission,
    revision: u64,
    mode: Mode,
    provider: Provider,
    model: String,
    authorized: bool,
    limit: u64,
    #[serde(default)]
    assist_extended: bool,
    #[serde(default)]
    assist_workflows: bool,
    #[serde(default)]
    manual_unpriced_authorized: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    auto_handoff: bool,
    /// Owner-declared or listing-verified tool-call support for the selected
    /// provider/model. None means unverified; Cloud tool turns stay refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tool_support: Option<bool>,
    #[serde(default)]
    manual_provider: Option<Provider>,
    #[serde(default)]
    manual_model: String,
    #[serde(default)]
    manual_input_bytes_limit: u32,
    #[serde(default)]
    manual_input_token_limit: u32,
    #[serde(default)]
    manual_output_token_limit: u32,
    #[serde(default)]
    manual_request_limit: u32,
    #[serde(default)]
    manual_generation: u64,
    #[serde(default)]
    manual_uncertain_acknowledged: u32, // legacy read only, zero on new writes
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_unscoped_reviews: Option<u32>,
    #[serde(default)]
    manual_entries: BTreeMap<String, ManualLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    receipt_head: Option<PageRef>,
    #[serde(default)]
    archived_usage: ArchivedUsage,
    #[serde(default)]
    additional: Vec<Profile>,
    entries: BTreeMap<String, Line>,
    credentials: BTreeMap<Provider, Vec<u8>>,
}
impl State {
    fn allows(&self, p: Provider, m: &str) -> bool {
        (self.provider == p && self.model == m)
            || (self.permission == Permission::Auto
                && self
                    .additional
                    .iter()
                    .any(|a| a.provider == p && a.model == m))
    }
}
impl Drop for State {
    fn drop(&mut self) {
        for key in self.credentials.values_mut() {
            c::secure_zero(key)
        }
    }
}
pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub(crate) fn process_nonce() -> &'static str {
    static NONCE: OnceLock<String> = OnceLock::new();
    NONCE.get_or_init(|| uuid::Uuid::new_v4().to_string()).as_str()
}
fn identity(v: &Vault) -> R<String> {
    if !v.is_unlocked() {
        return Err("Unlock UnoOne first".into());
    }
    Ok(v.vault_id().ok_or("Vault identity unavailable")?.into())
}
fn load(v: &Vault) -> R<State> {
    let id = identity(v)?;
    let path = v
        .vault_root()
        .join("VAULT/records")
        .join(format!("{ID}.enc.json"));
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Ok(m) if m.is_file() && m.len() <= 4 * 1024 * 1024 => {}
        _ => return Err("Provider state inaccessible; retained".into()),
    }
    let (r, raw) = v
        .read_record(ID)
        .map_err(|_| "Provider state authentication failed")?;
    if r.tombstone
        || r.record_id != ID
        || r.origin_platform != "smartbridge"
        || raw.len() < 40
        || raw.len() > 1_048_576
    {
        return Err("Invalid provider envelope".into());
    }
    let mut key = c::derive_domain_key(v.master_key().ok_or("Locked")?, DOMAIN);
    let result = c::decrypt(
        &key,
        raw[..24].try_into().map_err(|_| "Nonce")?,
        &raw[24..],
        id.as_bytes(),
    );
    c::secure_zero(&mut key);
    let mut plain = result.map_err(|_| "Provider envelope rejected")?;
    let mut value: serde_json::Value =
        serde_json::from_slice(&plain).map_err(|_| "Provider data invalid; not reset".to_owned())?;
    c::secure_zero(&mut plain);
    migrate_removed_providers(&mut value);
    let mut state: State = serde_json::from_value(value)
        .map_err(|_| "Provider data invalid; not reset".to_owned())?;
    normalize_reviews(&mut state)?;
    Ok(state)
}

fn migrate_removed_providers(value: &mut serde_json::Value) -> bool {
    const REMOVED: [&str; 3] = ["openai", "gemini", "anthropic"];
    let removed = |v: &serde_json::Value| {
        v.as_str()
            .is_some_and(|id| REMOVED.contains(&id))
    };
    let mut changed = false;
    if value.get("provider").is_some_and(removed) {
        value["mode"] = serde_json::json!("local");
        value["provider"] = serde_json::json!("ollama");
        value["model"] = serde_json::json!("");
        value["authorized"] = serde_json::json!(false);
        value["manual_unpriced_authorized"] = serde_json::json!(false);
        value["manual_provider"] = serde_json::Value::Null;
        value["manual_model"] = serde_json::json!("");
        value["auto_handoff"] = serde_json::json!(false);
        value["tool_support"] = serde_json::Value::Null;
        value["additional"] = serde_json::json!([]);
        changed = true;
    }
    if value.get("manual_provider").is_some_and(removed) {
        value["manual_provider"] = serde_json::Value::Null;
        value["manual_model"] = serde_json::json!("");
        changed = true;
    }
    if let Some(credentials) = value.get_mut("credentials").and_then(|v| v.as_object_mut()) {
        for id in REMOVED {
            if credentials.remove(id).is_some() {
                changed = true;
            }
        }
    }
    if let Some(additional) = value.get_mut("additional").and_then(|v| v.as_array_mut()) {
        let before = additional.len();
        additional.retain(|profile| !profile.get("provider").is_some_and(removed));
        changed |= additional.len() != before;
    }
    for key in ["entries", "manual_entries"] {
        if let Some(entries) = value.get_mut(key).and_then(|v| v.as_object_mut()) {
            let before = entries.len();
            entries.retain(|_, line| !line.get("provider").is_some_and(removed));
            changed |= entries.len() != before;
        }
    }
    if changed {
        value["receipt_head"] = serde_json::Value::Null;
    }
    changed
}
// Immutable, authenticated replay pages. Publish a page BEFORE the single
// journalled state update which installs its pointer and the next reservation.
// A crash can leave an orphan, never a committed deletion without a pointer.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PageRef {
    id: String,
    hash: String,
    depth: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiptPage {
    previous: Option<PageRef>,
    rows: BTreeMap<String, ManualLine>,
}
#[derive(Default, Serialize, Deserialize)]
struct ArchivedUsage {
    requests: u64,
    input: u64,
    output: u64,
    incomplete: u64,
}
const PAGE_ROWS: usize = 128;
const ACTIVE_ROWS: usize = 256;
const RECORD_LIMIT: usize = 1_048_576;
const PAGE_DOMAIN: &str = "unoone.power.smartbridge.replay.v1";
fn page_aad(v: &Vault, id: &str) -> R<String> {
    Ok(format!("{}:{id}", identity(v)?))
}
fn read_page(v: &Vault, link: &PageRef) -> R<ReceiptPage> {
    let id = uuid::Uuid::parse_str(&link.id).map_err(|_| "Invalid receipt page")?;
    if link.id != id.to_string() || link.depth == 0 {
        return Err("Invalid replay chain".into());
    }
    let path = v
        .vault_root()
        .join("VAULT/records")
        .join(format!("{}.enc.json", link.id));
    let meta = std::fs::symlink_metadata(path).map_err(|_| "Receipt archive unavailable")?;
    if !meta.is_file() || meta.len() > 4 * 1024 * 1024 {
        return Err("Invalid replay file".into());
    }
    let (record, bytes) = v
        .read_record(&link.id)
        .map_err(|_| "Cannot verify receipt archive")?;
    if record.record_id != link.id
        || record.origin_platform != "smartbridge-replay"
        || !(40..=RECORD_LIMIT).contains(&bytes.len())
        || digest(&bytes) != link.hash
    {
        return Err("Receipt archive identity changed".into());
    }
    let aad = page_aad(v, &link.id)?;
    let mut key = c::derive_domain_key(v.master_key().ok_or("Locked")?, PAGE_DOMAIN);
    let result = c::decrypt(
        &key,
        bytes[..24].try_into().map_err(|_| "Invalid nonce")?,
        &bytes[24..],
        aad.as_bytes(),
    );
    c::secure_zero(&mut key);
    let mut plain = result.map_err(|_| "Invalid receipt ciphertext")?;
    let parsed = serde_json::from_slice::<ReceiptPage>(&plain);
    c::secure_zero(&mut plain);
    let page = parsed.map_err(|_| "Invalid receipt archive")?;
    if page.rows.is_empty()
        || page.rows.len() > PAGE_ROWS
        || page.rows.values().any(|l| !l.settled)
        || page.previous.as_ref().map_or(0, |p| p.depth) != link.depth - 1
    {
        return Err("Broken replay chain".into());
    }
    Ok(page)
}
fn check_archive(v: &Vault, s: &State, attempt: &str) -> R<()> {
    let mut next = s.receipt_head.clone();
    while let Some(link) = next {
        let page = read_page(v, &link)?;
        if page.rows.contains_key(attempt) {
            return Err("Duplicate archived attempt".into());
        }
        next = page.previous;
    }
    Ok(())
}
impl ManualLine {
    fn needs_review(&self) -> bool {
        self.uncertain && !self.charge_reviewed
    }
    fn targets(&self, provider: Provider, model: &str) -> bool {
        self.provider == provider && self.model == model
    }
}

fn normalize_reviews(s: &mut State) -> R<()> {
    // An old count could cover unrelated models even when it equals the total.
    // Preserve it for audit. Never grant consent or write the vault on read.
    if s.manual_uncertain_acknowledged != 0 {
        if s.legacy_unscoped_reviews.is_some() {
            return Err("Conflicting provider review versions".into());
        }
        s.legacy_unscoped_reviews = Some(std::mem::take(&mut s.manual_uncertain_acknowledged));
    }
    if s.manual_entries.values().any(|l| {
        l.charge_reviewed && (!l.uncertain || !l.settled || l.not_dispatched)
    }) {
        return Err("Invalid provider review record".into());
    }
    Ok(())
}

fn archivable(_s: &State, line: &ManualLine) -> bool {
    line.settled && !line.needs_review()
}
fn root_size(s: &State) -> R<usize> {
    let mut bytes = serde_json::to_vec(s).map_err(|_| "Cannot measure provider state")?;
    let len = bytes.len();
    c::secure_zero(&mut bytes);
    Ok(len)
}
fn compact(v: &mut Vault, s: &mut State) -> R<()> {
    let ids: Vec<_> = s
        .manual_entries
        .iter()
        .filter(|(_, l)| archivable(s, l))
        .take(PAGE_ROWS)
        .map(|(id, _)| id.clone())
        .collect();
    if ids.is_empty() {
        return Err("Reconcile outstanding usage before continuing".into());
    }
    let mut rows = BTreeMap::new();
    for id in ids {
        let line = s.manual_entries.remove(&id).ok_or("Receipt changed")?;
        if line.generation == s.manual_generation && !line.not_dispatched {
            let a = &mut s.archived_usage;
            a.requests = a.requests.saturating_add(1);
            a.input = a.input.saturating_add(line.input_tokens.unwrap_or(0));
            a.output = a.output.saturating_add(line.output_tokens.unwrap_or(0));
            if line.input_tokens.is_none() || line.output_tokens.is_none() {
                a.incomplete = a.incomplete.saturating_add(1);
            }
        }
        rows.insert(id, line);
    }
    let depth = s
        .receipt_head
        .as_ref()
        .map_or(0, |p| p.depth)
        .checked_add(1)
        .ok_or("Invalid archive depth")?;
    let page = ReceiptPage {
        previous: s.receipt_head.clone(),
        rows,
    };
    let record = Record::new(RecordType::ContextSnapshot, "smartbridge-replay", "local");
    let id = record.record_id.clone();
    let path = v
        .vault_root()
        .join("VAULT/records")
        .join(format!("{id}.enc.json"));
    if !matches!(std::fs::symlink_metadata(path),Err(e) if e.kind()==std::io::ErrorKind::NotFound) {
        return Err("Archive path unavailable".into());
    }
    let aad = page_aad(v, &id)?;
    let mut plain = serde_json::to_vec(&page).map_err(|_| "Cannot encode receipt page")?;
    let mut key = c::derive_domain_key(v.master_key().ok_or("Locked")?, PAGE_DOMAIN);
    let nonce = c::generate_nonce();
    let sealed = c::encrypt(&key, &nonce, &plain, aad.as_bytes());
    c::secure_zero(&mut key);
    c::secure_zero(&mut plain);
    let mut body = nonce.to_vec();
    body.extend(sealed.map_err(|_| "Cannot seal receipt page")?);
    if body.len() > RECORD_LIMIT {
        return Err("Receipt page too large".into());
    }
    let link = PageRef {
        id,
        hash: digest(&body),
        depth,
    };
    v.write_record(record, &body)
        .map_err(|_| "Receipt page not saved; no dispatch")?;
    read_page(v, &link)?;
    s.receipt_head = Some(link);
    Ok(())
}
fn save(v: &mut Vault, s: &State) -> R<()> {
    let id = identity(v)?;
    let mut key = c::derive_domain_key(v.master_key().ok_or("Locked")?, DOMAIN);
    let nonce = c::generate_nonce();
    let mut plain = serde_json::to_vec(s).map_err(|_| "Provider data encoding failed")?;
    let encrypted = c::encrypt(&key, &nonce, &plain, id.as_bytes());
    c::secure_zero(&mut key);
    c::secure_zero(&mut plain);
    let mut body = nonce.to_vec();
    body.extend(encrypted.map_err(|_| "Provider data sealing failed")?);
    // Pending -> two u64 counters plus revision/flag changes. Reserve space
    // before network I/O and on every concurrent settings write.
    let margin = if s.manual_entries.values().any(|l| !l.settled) {
        128
    } else {
        0
    };
    if body.len() > RECORD_LIMIT - margin {
        return Err("Ledger full; reconcile before proceeding".into());
    }
    let mut r = Record::new(RecordType::ContextSnapshot, "smartbridge", "local");
    r.record_id = ID.into();
    v.write_record(r, &body)
        .map_err(|_| "Provider state not confirmed; reload before retry".into())
}
fn totals(s: &State) -> R<(u64, u64)> {
    let mut held = 0u64;
    let mut spent = 0u64;
    for l in s.entries.values() {
        let a = if l.settled { &mut spent } else { &mut held };
        *a = a.checked_add(l.amount).ok_or("Accounting overflow")?;
    }
    Ok((held, spent))
}
/// Caller already holds the Vault handle and the active-task transaction.
pub(crate) fn sb23_current(v: &Vault) -> R<View> { view(v, &load(v)?) }
// Verify the exact billing row under the SAME journal lock as POST entry or
// reply release. Neither an active key nor a provider reply is a receipt.
pub(crate) fn sb23_bill_matches(v:&Vault, task:&str, run:u64, round:u64, body:&str,
    limit:u32, settled:Option<(Option<u64>,Option<u64>)>)->R<bool> {
    let s=load(v)?;
    let task=digest(task.as_bytes());
    let key=digest(format!("{task}:sb22:{}:{run}:{round}", process_nonce()).as_bytes());
    Ok(s.manual_entries.get(&key).is_some_and(|line| {
        line.task==task && line.body==body && line.revision==s.revision
        && line.generation==s.manual_generation && Some(line.provider)==s.manual_provider
        && line.model==s.manual_model && !line.not_dispatched && !line.uncertain
        && line.request_output_limit==limit && line.provider_default == (limit == 0)
        && match settled {
            None => !line.settled,
            Some(pair) => line.settled && pair==(line.input_tokens,line.output_tokens),
        }
    }))
}
fn view(v: &Vault, s: &State) -> R<View> {
    let (held_micro, spent_micro) = totals(s)?;
    // No monetary eligibility check for BYOK. Historical rows remain intact.
    let catalog: Vec<_> = if s.manual_unpriced_authorized {
        Vec::new()
    } else {
        tariff::Tariff::catalog()
    }
    .into_iter()
    .filter_map(|(provider, model, t)| {
        Some(Rate {
            provider,
            model,
            configured: s.credentials.contains_key(&provider),
            brief_micro: t.maximum(512)?,
            standard_micro: t.maximum(s.direct_limits.map_or(4096, |c| c.output_tokens))?,
            task_micro: t.task_micro,
            expires: t.expires(),
        })
    })
    .collect();
    let dispatch_enabled = s.mode != Mode::Local
        && s.authorized
        && catalog.iter().any(|rate| {
            rate.configured
                && s.allows(rate.provider, &rate.model)
                // A large direct override must not disable smaller workflow requests.
                // Exact pricing and reservation are still required for each selected lane.
                && rate.brief_micro.min(rate.standard_micro) <= rate.task_micro
                && rate.brief_micro.min(rate.standard_micro)
                    <= s.limit
                        .saturating_sub(held_micro.saturating_add(spent_micro))
        });
    let manual_requests_used = s
        .manual_entries
        .values()
        .filter(|line| line.generation == s.manual_generation && !line.not_dispatched)
        .count() as u64;
    let manual_requests_used = manual_requests_used.saturating_add(s.archived_usage.requests);
    let (manual_input_tokens_used, manual_output_tokens_used) = s
        .manual_entries
        .values()
        .filter(|line| line.generation == s.manual_generation && !line.not_dispatched)
        .fold(
            (s.archived_usage.input, s.archived_usage.output),
            |(input, output), line| {
                (
                    input.saturating_add(line.input_tokens.unwrap_or(0) as u64),
                    output.saturating_add(line.output_tokens.unwrap_or(0) as u64),
                )
            },
        );
    let manual_usage_unknown_requests = s
        .manual_entries
        .values()
        .filter(|line| {
            line.generation == s.manual_generation && !line.not_dispatched
                && (line.input_tokens.is_none() || line.output_tokens.is_none())
        })
        .count() as u64;
    let manual_usage_unknown_requests =
        manual_usage_unknown_requests.saturating_add(s.archived_usage.incomplete);
    let manual_unsettled = s
        .manual_entries
        .values()
        .filter(|line| !line.settled)
        .count()
        .min(u32::MAX as usize) as u32;
    let unresolved_total = s.manual_entries.values().filter(|line| line.needs_review())
        .count().min(u32::MAX as usize) as u32;
    let manual_unsettled_selected = s
        .manual_entries
        .values()
        .filter(|line| !line.settled && line.provider == s.provider && line.model == s.model)
        .count()
        .min(u32::MAX as usize) as u32;
    let manual_uncertain_selected = s.manual_entries.values()
        .filter(|line| line.needs_review() && line.targets(s.provider, &s.model))
        .count().min(u32::MAX as usize) as u32;
    Ok(View {
        setup_snapshot: None,
        direct_limits: s.direct_limits,
        mode: s.mode,
        permission: s.permission,
        provider: s.provider,
        model: s.model.clone(),
        configured: s.credentials.contains_key(&s.provider),
        authorized: s.authorized,
        limit_micro: s.limit,
        held_micro,
        spent_micro,
        dispatch_enabled,
        manual_unpriced_authorized: s.manual_unpriced_authorized,
        auto_handoff: s.auto_handoff && s.mode == Mode::Hybrid && s.manual_unpriced_authorized,
        tool_support: s.tool_support,
        manual_input_bytes_limit: if s.manual_unpriced_authorized {
            s.manual_input_bytes_limit
        } else {
            s.direct_limits
                .map_or(MANUAL_MAX_INPUT_BYTES, |d| d.input_bytes)
        },
        manual_input_token_limit: s.manual_input_token_limit,
        manual_output_token_limit: if s.manual_unpriced_authorized {
            s.manual_output_token_limit
        } else {
            s.direct_limits.map_or(0, |d| d.output_tokens)
        },
        continuous_byok: true,
        manual_requests_used,
        manual_input_tokens_used,
        manual_output_tokens_used,
        manual_usage_unknown_requests,
        manual_unsettled,
        manual_uncertain_unacknowledged: unresolved_total,
        manual_unsettled_selected,
        manual_uncertain_selected,
        assist_extended: s.assist_extended,
        assist_workflows: s.assist_workflows,
        additional: s.additional.clone(),
        catalog,
        connected: s.credentials.keys().copied().collect(),
        native_setup: cfg!(windows),
        revision: s.revision,
        vault_id: identity(v)?,
    })
}
fn access<T>(shared: &Shared, f: impl FnOnce(&mut Vault, &mut State) -> R<T>) -> R<T> {
    let mut g = shared.lock().map_err(|_| "Vault unavailable")?;
    let v = g.as_mut().ok_or("Vault locked")?;
    let mut s = load(v)?;
    f(v, &mut s)
}
// The owner handle mutex is not shared by separately opened Vaults. Use the
// same OS transaction as active-task and Cloud authorization writers, in
// handle -> transaction order. Contention fails closed before reading/writing
// mutable state. No review, HTTP, tool execution or lock-reentrant callback
// may run here. Host callbacks reached by these mutators are epoch checks only.
fn mutate<T>(shared: &Shared, f: impl FnOnce(&mut Vault, &mut State) -> R<T>) -> R<T> {
    let mut g = shared.lock().map_err(|_| "Vault unavailable")?;
    let v = g.as_mut().ok_or("Vault locked")?;
    let _txn = crate::active_task::journal08::transaction(v)
        .map_err(|_| "Provider state busy or unavailable; no state change")?;
    let mut s = load(v)?;
    f(v, &mut s)
}
// A new host session is not evidence that an earlier paid request completed.
// Check before running even a deterministic workflow with no model stream.
pub(crate) fn executor_view(shared: &Shared, scope: BillingScope<'_>) -> R<View> {
    access(shared, |v, s| {
        if s.mode == Mode::Cloud {
            return Err("Choose Local or Hybrid for tool execution".into());
        }
        // Read both identities from one ledger snapshot. A reservation can
        // change without changing the policy revision.
        let task = digest(scope.task.as_bytes());
        let sibling = scope.sibling.map(|id| digest(id.as_bytes()));
        let same_task = |line_task: &str| {
            line_task == task || sibling.as_ref().is_some_and(|s| s == line_task)
        };
        // An unknown manual charge is marked settled for bookkeeping, not resolved.
        // Do not let a replacement Hybrid gateway fall through to local work for this task.
        if s.mode == Mode::Hybrid
            && s.manual_entries
                .values()
                .any(|l| l.needs_review() && same_task(&l.task))
        {
            return Err(
                "Reconcile the previous provider outcome before continuing this task".into(),
            );
        }
        let entries_block = s.entries.values().any(|line| {
            (!line.settled || line.pending_effect) && same_task(&line.task)
        });
        let manual_block = s.mode != Mode::Local
            && s.manual_entries.values().any(|line| {
                !line.settled && same_task(&line.task)
            });
        if entries_block || manual_block {
            return Err("Reconcile the previous attempt before execution".into());
        }
        view(v, s)
    })
}
// Evidence only. Never returns a View, credential, tool grant or model session.
#[cfg(feature = "smartbridge")]
pub(crate) struct CloudFileReceipt<'a> {
    pub owner: &'a str,
    pub revision: u64,
    pub thread: &'a str,
    pub parent: Option<&'a str>,
    pub id: &'a str,
    pub source: &'a str,
}
#[cfg(feature = "smartbridge")]
pub(crate) fn cloud_file_current(shared: &Shared, r: CloudFileReceipt<'_>) -> bool {
    settled_file_current(shared, Mode::Cloud, r)
}
#[cfg(feature = "smartbridge")]
pub(crate) fn settled_file_current(shared: &Shared, mode: Mode, r: CloudFileReceipt<'_>) -> bool {
    access(shared, |vault, s| {
        if s.mode != mode
            || !matches!(mode, Mode::Cloud | Mode::Hybrid)
            || s.revision != r.revision
            || identity(vault)? != r.owner
            || !manual_byok_auto_scope(&view(vault, s)?)
            || s.manual_provider != Some(s.provider)
            || s.manual_model != s.model
            || r.source != format!("{}:{}", s.provider.id(), s.model)
            || r.thread.is_empty()
            || r.thread == "default"
            || r.id.len() != 64
            || !r
                .id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Ok(false);
        }
        let task = digest(format!("conversation:{}", r.thread).as_bytes());
        let sibling = r.parent.map(|p| digest(p.as_bytes()));
        let attempt = digest(format!("{task}:file:{}", r.id).as_bytes());
        // Missing or archived evidence is not an authorization. Fail closed.
        Ok(s.manual_entries.get(&attempt).is_some_and(|line| {
            line.task == task
                && line.settled
                && !line.uncertain
                && line.revision == r.revision
                && line.generation == s.manual_generation
                && line.provider == s.provider
                && line.model == s.model
        }) && !s.entries.contains_key(&attempt)
            && !s.manual_entries.values().any(|l| !l.settled)
            && !s.entries.values().any(|l| {
                (!l.settled || l.pending_effect)
                    && (l.task == task || sibling.as_ref() == Some(&l.task))
            }))
    })
    .unwrap_or(false)
}
#[cfg(all(test, feature = "smartbridge"))]
#[test]
fn settled_file_is_not_general_cloud_authority() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    Vault::create(&root, b"synthetic-test-only-vault").unwrap();
    let mut v = Vault::open(&root).unwrap();
    v.unlock(b"synthetic-test-only-vault").unwrap();
    let shared = Arc::new(Mutex::new(Some(v)));
    let p = Provider::OllamaCloud;
    provision(
        &shared,
        &settings(&shared, Request::View).unwrap(),
        p,
        "fixture",
        &mut [b'X'; 32],
        || Ok(()),
    )
    .unwrap();
    let active = settings(
        &shared,
        Request::UseInChat {
            mode: Mode::Cloud,
            provider: p,
            model: "fixture".into(),
            listing_id: "fixture".into(),
            auto_handoff: false,
            tool_support: None,
            acknowledge_uncertain: false,
        },
    )
    .unwrap();
    let id = digest(b"file-one");
    let scope = || BillingScope {
        task: "conversation:t",
        sibling: None,
    };
    let eligible = |thread: &str, source: &str| {
        cloud_file_current(
            &shared,
            CloudFileReceipt {
                owner: &active.vault_id,
                revision: active.revision,
                thread,
                parent: None,
                id: &id,
                source,
            },
        )
    };
    let source = "ollama_cloud:fixture";
    let req = wire::Prepared::direct(p.target(), "fixture", "draft", 64).unwrap();
    let b = reserve_manual_linked(&shared, &active, scope(), &format!("file:{id}"), &req).unwrap();
    assert!(!eligible("t", source));
    b.record_manual_usage(None, None).unwrap();
    assert!(eligible("t", source));
    assert!(!eligible("other", source) && !eligible("t", "ollama_cloud:other"));
    assert!(executor_view(&shared, scope()).is_err());
    settings(&shared, Request::Revoke { provider: p }).unwrap();
    assert!(!eligible("t", source));
}
pub fn settings(shared: &Shared, r: Request) -> R<View> {
    if matches!(&r, Request::View) {
        access(shared, |v, s| view(v, s))
    } else {
        mutate(shared, |v, s| apply(v, s, r))
    }
}
/// Copy only the provider key needed for a bounded, read-only model-list
/// request. The owning State zeroes its copy on drop; the command must zero
/// the returned buffer immediately after the network operation.
pub(crate) fn discovery_input(
    shared: &Shared,
    provider: Provider,
    epoch: u64,
    expected: &str,
) -> R<(String, u64, Option<Vec<u8>>)> {
    access(shared, |v, s| {
        let owner = identity(v)?;
        if setup_snapshot(&owner, epoch, s.revision) != expected {
            return Err("Provider or Vault changed; reload settings".into());
        }
        if !provider.needs_key() {
            return Ok((owner, s.revision, None));
        }
        s.credentials
            .get(&provider)
            .cloned()
            .map(|key| (owner, s.revision, Some(key)))
            .ok_or_else(|| "Save this provider's key first".to_owned())
    })
}
// A challenge is a stale-view check, never a provider grant. Only an explicit
// second Use in Chat can review these receipts. Never finalize a live attempt.
fn check_target_review(s: &State, r: &Request, scope: &str, ticket: Option<&str>) -> R<()> {
    let Request::UseInChat { mode, provider, model, listing_id, auto_handoff,
        tool_support, acknowledge_uncertain } = r else {
        return if ticket.is_none() { Ok(()) } else { Err("SB_REVIEW_CHANGED".into()) };
    };
    let mut rows = Vec::new();
    for (id, line) in &s.manual_entries {
        if !line.targets(*provider, model) { continue; }
        if !line.settled { return Err("SB_TARGET_PENDING".into()); }
        if line.needs_review() {
            rows.push((id, &line.body, line.revision, line.generation));
        }
    }
    if rows.is_empty() {
        return if !*acknowledge_uncertain && ticket.is_none() { Ok(()) }
            else { Err("SB_REVIEW_CHANGED".into()) };
    }
    // BTreeMap iteration is stable. Bind the exact row set even if policy
    // revision did not advance. Never return receipt IDs to the webview.
    let bytes = serde_json::to_vec(&("charge-review-v1", scope, provider,
        model, mode, listing_id, auto_handoff, tool_support, &rows))
        .map_err(|_| "SB_REVIEW_CHANGED".to_owned())?;
    let current = digest(&bytes);
    if !*acknowledge_uncertain || ticket != Some(current.as_str()) {
        return Err(format!("SB_REVIEW_REQUIRED:{}:{}", rows.len(), current));
    }
    Ok(())
}

fn activate(s: &mut State, provider: Provider, model: &str, acknowledge_uncertain: bool) -> R<()> {
    if s.manual_entries.values().any(|l| l.targets(provider, model) && !l.settled) {
        return Err("SB_TARGET_PENDING".into());
    }
    for line in s.manual_entries.values_mut().filter(|l| l.targets(provider, model) && l.needs_review()) {
        if !acknowledge_uncertain || line.not_dispatched {
            return Err("SB_REVIEW_CHANGED".into());
        }
        line.charge_reviewed = true;
    }
    s.manual_generation = s
        .manual_generation
        .checked_add(1)
        .ok_or("Policy exhausted")?;
    s.archived_usage = ArchivedUsage::default();
    Ok(())
}
fn apply(v: &mut Vault, s: &mut State, r: Request) -> R<View> {
    apply_checked(v, s, r, "", None)
}
fn apply_checked(v: &mut Vault, s: &mut State, r: Request, scope: &str, ticket: Option<&str>) -> R<View> {
    check_target_review(s, &r, scope, ticket)?;
    match r {
        Request::View => return view(v, s),
        Request::ProviderDefaults { expected_revision } => {
            if s.revision != expected_revision
                || s.entries.values().any(|l| !l.settled || l.pending_effect)
                || s.manual_entries.values().any(|l| !l.settled)
            {
                return Err("Check revision and pending requests".into());
            }
            s.direct_limits = None;
            s.manual_input_bytes_limit = MANUAL_MAX_INPUT_BYTES;
            s.manual_input_token_limit = 0;
            s.manual_output_token_limit = 0;
            s.authorized = false;
            s.auto_handoff = false;
            s.tool_support = None;
            s.manual_unpriced_authorized = false;
            s.manual_provider = None;
            s.manual_model.clear();
            s.assist_extended = false;
            s.assist_workflows = false;
            s.permission = Permission::AskFirst;
            s.additional.clear();
        }
        Request::CloudLimits {
            expected_revision,
            limits,
        } => {
            // Only bytes and an optional, explicit u32 output override are enforced.
            if s.revision != expected_revision
                || !(1..=MANUAL_MAX_INPUT_BYTES).contains(&limits.input_bytes)
                || limits.output_tokens == 0
                || s.entries.values().any(|l| !l.settled || l.pending_effect)
                || s.manual_entries.values().any(|l| !l.settled)
            {
                return Err("Check limits, pending requests and policy revision".into());
            }
            // Changing a ceiling is never an authorization or a fresh usage allowance.
            s.direct_limits = Some(limits);
            s.manual_input_bytes_limit = limits.input_bytes;
            s.manual_input_token_limit = limits.manual_input_tokens;
            s.manual_output_token_limit = limits.output_tokens;
            s.authorized = false;
            s.auto_handoff = false;
            s.tool_support = None;
            s.manual_unpriced_authorized = false;
            s.manual_provider = None;
            s.manual_model.clear();
            s.assist_extended = false;
            s.assist_workflows = false;
            s.permission = Permission::AskFirst;
            s.additional.clear();
        }
        Request::Connect { .. } => return Err("Native setup required".into()),
        Request::Configure {
            mode,
            permission,
            provider,
            model,
            authorized,
            limit_micro,
            assist_extended,
            assist_workflows,
            additional,
        } => {
            if mode != Mode::Local
                && (!provider.chat_cloud() || additional.iter().any(|p| !p.provider.chat_cloud()))
            {
                return Err("Unsupported cloud selection".into());
            }
            if assist_workflows && (mode != Mode::Hybrid || provider.is_local()) {
                return Err("Workflow planning requires Hybrid and a cloud profile".into());
            }
            if (assist_extended && (mode != Mode::Hybrid || permission != Permission::Auto))
                || (!additional.is_empty()
                    && (mode == Mode::Local
                        || permission != Permission::Auto
                        || provider.is_local()
                        || additional.len() > 15
                        || additional.iter().any(|a| {
                            tariff::Tariff::current(a.provider, &a.model).is_none()
                                || !s.credentials.contains_key(&a.provider)
                        })))
            {
                return Err("Reselect available, configured profiles for automatic routing".into());
            }
            if authorized && mode != Mode::Local {
                if let Some(d) = s.direct_limits {
                    let fits = |p, m: &str| {
                        crate::smartbridge_route::fits_direct(
                            option_env!("UNOONE_BRIDGE_CAPS_V1"),
                            p,
                            m,
                            d.input_bytes as usize,
                            d.output_tokens,
                            None,
                            false,
                        )
                    };
                    if !fits(provider, &model)
                        || additional.iter().any(|a| !fits(a.provider, &a.model))
                    {
                        return Err(
                            "Cloud limits require a matching provider/model capability profile"
                                .into(),
                        );
                    }
                }
            }
            s.assist_extended = assist_extended;
            s.assist_workflows = assist_workflows && authorized;
            s.additional = additional;
            if limit_micro > LIMIT {
                return Err("Budget out of range".into());
            }
            if mode != Mode::Local {
                wire::Prepared::new(provider.target(), &model, "validate", 1)
                    .map_err(|_| "Enter a supported model identifier")?;
                if mode == Mode::Cloud && provider.is_local() {
                    return Err("Cloud mode requires a cloud provider".into());
                }
            }
            s.mode = mode;
            s.permission = permission;
            // Local disables dispatch; retain the owner's selected cloud model.
            if mode != Mode::Local {
                s.provider = provider;
                s.model = model;
            }
            // Local reset must not overwrite migrated accounting records.
            if mode != Mode::Local {
                s.limit = limit_micro;
            }
            s.authorized = mode != Mode::Local && authorized;
            // A changed profile or mode cannot inherit manual egress consent.
            s.auto_handoff = false;
            s.tool_support = None;
            s.manual_unpriced_authorized = false;
            s.manual_provider = None;
            s.manual_model.clear();
        }
        // Called only after snapshot and native listing checks. State is a temporary
        // decrypted copy; only the validated inner operation bumps and saves once.
        Request::UseInChat {
            mode,
            provider,
            model,
            acknowledge_uncertain,
            auto_handoff,
            tool_support,
            ..
        } => {
            if auto_handoff && mode != Mode::Hybrid {
                return Err("Automatic planning requires Hybrid".into());
            }
            s.auto_handoff = auto_handoff;
            if !provider.chat_cloud() || mode == Mode::Local {
                return Err("SB_INVALID_TARGET".into());
            }
            if !s.credentials.contains_key(&provider) {
                return Err("SB_KEY_MISSING".into());
            }
            if s.entries.values().any(|line| !line.settled || line.pending_effect) {
                return Err("SB_EFFECT_PENDING".into());
            }
            validate_connection(provider, Some(&model))?;
            let bytes = s
                .direct_limits
                .map_or(MANUAL_MAX_INPUT_BYTES, |d| d.input_bytes);
            let output = match s.direct_limits {
                Some(d) => d.output_tokens,
                None => crate::smartbridge_route::byok_default(
                    option_env!("UNOONE_BRIDGE_CAPS_V1"),
                    provider,
                    &model,
                )
                .ok_or("No eligible model profile")?,
            };
            if !crate::smartbridge_route::fits_byok(
                option_env!("UNOONE_BRIDGE_CAPS_V1"),
                provider,
                &model,
                1,
                output,
            ) {
                return Err(
                    "Check the selected model and its configured output restriction".into(),
                );
            }
            activate(s, provider, &model, acknowledge_uncertain)?;
            s.mode = mode;
            s.provider = provider;
            s.model = model.clone();
            s.permission = Permission::AskFirst;
            s.authorized = false;
            s.additional.clear();
            s.assist_extended = false;
            s.assist_workflows = false;
            s.manual_unpriced_authorized = true;
            s.manual_provider = Some(provider);
            s.manual_model = model;
            s.tool_support = tool_support;
            s.manual_input_bytes_limit = bytes;
            s.manual_output_token_limit = output;
            s.manual_input_token_limit = 0; // deprecated: input is reported, never estimated
        }
        Request::ManualUnpriced {
            expected_revision,
            provider,
            model,
            authorized,
            input_bytes_limit,
            input_token_limit,
            output_token_limit,
            request_limit,
            acknowledge_uncertain,
        } => {
            if s.revision != expected_revision {
                return Err("Provider policy changed; review it again".into());
            }
            if !authorized {
                s.auto_handoff = false;
                s.manual_unpriced_authorized = false;
                s.manual_provider = None;
                s.manual_model.clear();
            } else {
                if !provider.chat_cloud()
                    || provider != s.provider
                    || model != s.model
                    || s.mode == Mode::Local
                    || s.permission != Permission::AskFirst
                    || s.authorized
                    || s.assist_extended
                    || s.assist_workflows
                    || !s.additional.is_empty()
                    || !s.credentials.contains_key(&provider)
                    || (s.direct_limits.is_none()
                        && (input_bytes_limit > 16384
                            || output_token_limit > 1024
                            || input_token_limit > 4096))
                    || !crate::smartbridge_route::fits_direct(
                        option_env!("UNOONE_BRIDGE_CAPS_V1"),
                        provider,
                        &model,
                        input_bytes_limit as usize,
                        output_token_limit,
                        Some(input_token_limit),
                        false,
                    )
                    || s.direct_limits.is_some_and(|d| {
                        input_bytes_limit != d.input_bytes
                            || input_token_limit != d.manual_input_tokens
                            || output_token_limit != d.output_tokens
                    })
                    || !valid_manual_caps(
                        input_bytes_limit,
                        input_token_limit,
                        output_token_limit,
                        request_limit,
                    )
                    || s.manual_entries.values().any(|line| !line.settled && line.provider == provider && line.model == model)
                {
                    return Err("Manual BYOK policy is not eligible or has unresolved usage".into());
                }
                activate(s, provider, &model, acknowledge_uncertain)?;
                wire::Prepared::new(provider.target(), &model, "validate", output_token_limit)
                    .map_err(|_| "Enter a supported fixed-provider model identifier")?;

                s.manual_unpriced_authorized = true;
                s.manual_provider = Some(provider);
                s.manual_model = model;
                s.manual_input_bytes_limit = input_bytes_limit;
                s.manual_input_token_limit = input_token_limit;
                s.manual_output_token_limit = output_token_limit;
                s.manual_request_limit = request_limit;
            }
        }
        Request::Revoke { provider } => {
            if let Some(mut key) = s.credentials.remove(&provider) {
                c::secure_zero(&mut key)
            }
            s.additional.retain(|a| a.provider != provider);
            if s.provider == provider {
                s.assist_workflows = false;
                s.tool_support = None;
                s.authorized = false; /* Cloud stays blocked. Never silently change to Local. */
            }
            if s.manual_provider == Some(provider) {
                s.auto_handoff = false;
                s.manual_unpriced_authorized = false;
                s.manual_provider = None;
                s.manual_model.clear();
            }
        }
    }
    bump(s)?;
    save(v, s)?;
    view(v, s)
}
fn bump(s: &mut State) -> R<()> {
    s.revision = s.revision.checked_add(1).ok_or("Policy exhausted")?;
    Ok(())
}
pub(crate) fn validate_connection(p: Provider, model: Option<&str>) -> R<()> {
    if !p.chat_cloud() || model.is_some_and(|id| !wire::model_id(id)) {
        return Err("Choose a cloud provider and a valid model ID".into());
    }
    Ok(())
}
/// Native dialog only. Saving without a model clears the selection, never the ledger.
pub fn provision<'a>(
    shared: &Shared,
    expected: &View,
    p: Provider,
    model: impl Into<Option<&'a str>>,
    secret: &mut [u8],
    check: impl FnOnce() -> R<()>,
) -> R<View> {
    let model = model.into();
    let out = mutate(shared, |v, s| {
        check()?;
        validate_connection(p, model)?;
        if identity(v)? != expected.vault_id
            || s.revision != expected.revision
            || !(8..=4096).contains(&secret.len())
            || !secret.iter().all(u8::is_ascii_graphic)
        {
            return Err("Provider or session changed, or invalid key format".into());
        }
        if let Some(mut old) = s.credentials.insert(p, secret.to_vec()) {
            c::secure_zero(&mut old)
        }
        s.provider = p;
        s.model = model.unwrap_or_default().to_owned();
        s.authorized = false;
        s.auto_handoff = false;
        s.manual_unpriced_authorized = false;
        s.manual_provider = None;
        s.manual_model.clear();
        s.permission = Permission::AskFirst;
        s.additional.clear();
        s.assist_extended = false;
        s.assist_workflows = false;
        bump(s)?;
        save(v, s)?;
        view(v, s)
    });
    c::secure_zero(secret);
    out
}
pub struct Binding {
    shared: Shared,
    owner: String,
    revision: u64,
    provider: Provider,
    model: String,
    manual_unpriced: bool,
    attempt: String,
    body: String,
}
impl Binding {
    pub fn matches(&self, r: &wire::Prepared) -> bool {
        self.provider.target() == r.target()
            && self.model == r.model()
            && self.body == digest(r.payload())
    }
    pub(crate) fn is_manual_unpriced(&self) -> bool {
        self.manual_unpriced
    }
    pub fn current(&self) -> bool {
        access(&self.shared, |v, s| Ok(self.valid(v, s))).unwrap_or(false)
    }
    fn valid(&self, v: &Vault, s: &State) -> bool {
        let identity_matches = identity(v).ok().as_ref() == Some(&self.owner)
            && s.revision == self.revision
            && s.credentials.contains_key(&self.provider)
            && s.mode != Mode::Local;
        if !identity_matches {
            return false;
        }
        if self.manual_unpriced {
            return s.manual_unpriced_authorized
                && s.permission == Permission::AskFirst
                && s.manual_provider == Some(self.provider)
                && s.manual_model == self.model
                && s.entries.get(&self.attempt).is_none()
                && s.manual_entries.get(&self.attempt).is_some_and(|line| {
                    !line.settled
                        && !line.uncertain
                        && line.revision == s.revision
                        && line.body == self.body
                        && line.provider == self.provider
                        && line.model == self.model
                        && line.generation == s.manual_generation
                });
        }
        s.authorized
            && s.entries.get(&self.attempt).is_some_and(|l| {
                !l.settled
                    && l.revision == s.revision
                    && l.body == self.body
                    && s.allows(l.provider, &l.model)
                    && l.provider == self.provider
                    && l.model == self.model
            })
            && totals(s)
                .ok()
                .and_then(|(h, p)| h.checked_add(p))
                .is_some_and(|n| n <= s.limit)
    }
    // Close this exact attempt only. Rejections carry no token receipt and
    // do not assert zero cost. Ambiguous transport outcomes keep the hold.
    pub(crate) fn finish_manual_error(&self, error: &wire::Error) -> R<()> {
        if wire::error_is_definitive_rejection(error) {
            self.record_manual_usage(None, None)
        } else {
            self.mark_manual_uncertain()
        }
    }

    pub(crate) fn record_manual_usage(&self, input: Option<u64>, output: Option<u64>) -> R<()> {
        if !self.manual_unpriced {
            return Err("Not a manual BYOK reservation".into());
        }
        mutate(&self.shared, |v, s| self.record_manual_usage_in_transaction(v, s, input, output))
    }
    fn record_manual_usage_in_transaction(&self, v: &mut Vault, s: &mut State,
        input: Option<u64>, output: Option<u64>) -> R<()> {
        if identity(v)? != self.owner {
            return Err("Wrong vault".into());
        }
        let current_revision = s.revision == self.revision;
        let current_generation = s.manual_generation;
        let authorized = s.manual_unpriced_authorized;
        let line = s
            .manual_entries
            .get_mut(&self.attempt)
            .ok_or("Missing manual request")?;
        if line.settled || line.body != self.body || line.revision != self.revision {
            return Err("Manual request already finalized".into());
        }
        let current_generation = line.generation == current_generation;
        let caps = line.caps;
        line.settled = true;
        line.input_tokens = input;
        line.output_tokens = output;
        // A missing bound on a legacy line is not consent to provider defaults.
        let exceeded = if line.provider_default {
            line.request_output_limit != 0 || caps.output_token_limit != 0
        } else {
            line.request_output_limit == 0
                || (caps.output_token_limit != 0
                    && line.request_output_limit > caps.output_token_limit)
                || output.is_some_and(|n| n > u64::from(line.request_output_limit))
        };
        let stale = !current_revision || !current_generation || !authorized;
        line.uncertain = stale; // Missing usage is unknown telemetry, not an uncertain provider outcome.
        if exceeded || (stale && line.targets(s.provider, &s.model)) {
            let revoke = s.manual_unpriced_authorized;
            s.auto_handoff = false;
            s.manual_unpriced_authorized = false;
            if revoke {
                bump(s)?;
            }
        }
        save(v, s)?;
        if exceeded {
            Err("Provider reported usage beyond the selected output limit; authorization suspended".into())
        } else if stale {
            Err("Provider usage recorded, but policy changed before delivery".into())
        } else {
            Ok(())
        }
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn scoped_first_live<T>(&self,
        worker: &crate::active_task::journal08::CloudFirstWorker,
        conversation: &str,
        approval: impl FnOnce(&Vault) -> R<()>,
        action: impl FnOnce() -> R<T>,
    ) -> R<T> {
        self.scoped_first_transaction(worker, conversation, approval, |_,_| action())
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn enter_scoped_post<T>(&self,
        worker: &crate::active_task::journal08::CloudFirstWorker,
        conversation: &str, approval: impl FnOnce(&Vault) -> R<()>,
        action: impl FnOnce() -> R<T>,
    ) -> R<T> {
        self.scoped_first_transaction(worker, conversation, approval, |v, s| {
            let conversation = digest(conversation.as_bytes());
            let mark = s.manual_entries.get_mut(&self.attempt).and_then(|line|line.typed_entry.as_mut())
                .filter(|entry| entry.conversation == conversation && !entry.may_have_entered)
                .ok_or("Missing, stale or already entered typed reservation")?;
            // Persist and read back BEFORE the transport's one-shot transition.
            // A crash from this point forward conservatively holds the attempt.
            mark.may_have_entered = true;
            save(v,s)?;
            let observed = load(v)?;
            if !observed.manual_entries.get(&self.attempt).is_some_and(|line| !line.settled && line.body == self.body
                && line.typed_entry.as_ref().is_some_and(|e| e.conversation == conversation && e.may_have_entered)) {
                return Err("Typed POST entry not durably readable".into());
            }
            action()
        })
    }

    #[cfg(feature = "smartbridge")]
    fn scoped_first_transaction<T>(&self,
        worker: &crate::active_task::journal08::CloudFirstWorker,
        conversation: &str,
        approval: impl FnOnce(&Vault) -> R<()>,
        action: impl FnOnce(&mut Vault, &mut State) -> R<T>,
    ) -> R<T> {
        let mut guard = self.shared.lock().map_err(|_| "Vault unavailable")?;
        let v = guard.as_mut().ok_or("Vault locked")?;
        crate::active_task::journal08::with_cloud_first_transaction(v, worker, conversation, |v| {
            let mut s = load(v)?;
            if s.mode != Mode::Cloud || !self.manual_unpriced || !self.valid(v, &s) {
                return Err("Cloud attempt no longer current".into());
            }
            approval(v)?;
            action(v, &mut s)
        })
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn settle_scoped_first(&self,
        worker: &crate::active_task::journal08::CloudFirstWorker,
        conversation: &str,
        approval: impl FnOnce(&Vault) -> R<()>,
        input: Option<u64>, output: Option<u64>,
    ) -> R<()> {
        self.scoped_first_transaction(worker, conversation, approval,
            |v, s| {
                if !s.manual_entries.get(&self.attempt).is_some_and(|line| line.typed_entry.as_ref().is_some_and(|m|m.may_have_entered)) {
                    return Err("No typed POST entry to settle".into());
                }
                self.record_manual_usage_in_transaction(v, s, input, output)
            })
    }
    #[cfg(feature = "smartbridge")]
    pub(crate) fn settle_scoped_not_dispatched(
        &self, entry: &wire::tool_wire::RoundEntryControl,
        proof: wire::tool_wire::NeverEntered<'_>,
    ) -> R<()> {
        if !self.manual_unpriced || !entry.accepts(proof) { return Err("No exact pre-POST proof".into()); }
        mutate(&self.shared, |v, s| {
            if identity(v)? != self.owner { return Err("Wrong Vault".into()); }
            let line = s.manual_entries.get_mut(&self.attempt).ok_or("Missing attempt")?;
            if line.settled || line.body != self.body || line.revision != self.revision
                || line.provider != self.provider || line.model != self.model { return Err("Attempt mismatch".into()); }
            line.settled = true;
            line.not_dispatched = true;
            line.input_tokens = None;
            line.output_tokens = None;
            save(v,s)?;
            let check = load(v)?;
            if !check.manual_entries.get(&self.attempt).is_some_and(|r| r.settled && r.not_dispatched && !r.uncertain && r.body == self.body) {
                return Err("Pre-POST settlement could not be verified".into());
            }
            Ok(())
        })
    }

    #[cfg(feature = "smartbridge")]
    fn with_scoped_first_settled<T>(
        &self,
        worker: &crate::active_task::journal08::CloudFirstWorker,
        conversation: &str,
        approval: impl FnOnce(&Vault) -> R<()>,
        action: impl FnOnce(&mut Vault, &mut State) -> R<T>,
    ) -> R<T> {
        let mut guard = self.shared.lock().map_err(|_| "Vault unavailable")?;
        let v = guard.as_mut().ok_or("Vault locked")?;
        crate::active_task::journal08::with_cloud_first_transaction(v, worker, conversation, |v| {
            let mut s = load(v)?;
            if s.mode != Mode::Cloud || !self.manual_unpriced || identity(v)? != self.owner
                || s.revision != self.revision || !s.manual_unpriced_authorized
                || s.manual_provider != Some(self.provider) || s.manual_model != self.model
                || s.permission != Permission::AskFirst || !s.credentials.contains_key(&self.provider)
                || !s.manual_entries.get(&self.attempt).is_some_and(|line| {
                    line.settled && !line.uncertain && !line.not_dispatched
                        && line.typed_entry.as_ref().is_some_and(|e|e.may_have_entered) && line.generation == s.manual_generation
                        && line.revision == s.revision && line.body == self.body
                        && line.model == self.model && line.provider == self.provider
                }) {
                return Err("First round lacks current exact accepted settlement".into());
            }
            approval(v)?;
            action(v, &mut s)
        })
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn authorize_scoped_observation(&self,
        worker: &crate::active_task::journal08::CloudFirstWorker, conversation: &str,
        approval: impl FnOnce(&Vault) -> R<()>,
    ) -> R<()> {
        self.with_scoped_first_settled(worker, conversation, approval, |_, _| Ok(()))
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn reserve_scoped_second(&self,
        worker: &crate::active_task::journal08::CloudFirstWorker, conversation: &str,
        approval: impl FnOnce(&Vault) -> R<()>, snapshot: &View, task: &str, r: &wire::Prepared,
    ) -> R<Binding> {
        self.with_scoped_first_settled(worker, conversation, approval, |v, s| {
            let parent = format!("conversation:{conversation}");
            reserve_manual_in_transaction(v,s,&self.shared,snapshot,
                BillingScope {task, sibling:Some(&parent)}, "observation:v1:round:2", r, Some(conversation))
        })
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn retire_scoped_lineage(&self, retire: impl FnOnce(&mut Vault) -> R<()>) -> R<()> {
        mutate(&self.shared, |v, _| {
            if identity(v)? != self.owner { return Err("Wrong Vault".into()); }
            retire(v)
        })
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn mark_conversation_manual_entered(shared: &Shared, conversation: &str) -> R<()> {
        mutate(shared, |v, s| {
            let conversation = digest(conversation.as_bytes());
            let mut changed = false;
            for line in s.manual_entries.values_mut() {
                if line.settled {
                    continue;
                }
                if let Some(entry) = line.typed_entry.as_mut() {
                    if entry.conversation == conversation && !entry.may_have_entered {
                        entry.may_have_entered = true;
                        changed = true;
                    }
                }
            }
            if changed {
                save(v, s)?;
            }
            Ok(())
        })
    }

    #[cfg(feature = "smartbridge")]
    pub(crate) fn abandon_conversation_manual(shared: &Shared, conversation: &str) -> R<()> {
        mutate(shared, |v, s| {
            let conversation_digest = digest(conversation.as_bytes());
            let task_digest = digest(format!("conversation:{conversation}").as_bytes());
            let mut changed = false;
            let mut revoke = false;
            for line in s.manual_entries.values_mut() {
                if line.settled {
                    continue;
                }
                let belongs = line
                    .typed_entry
                    .as_ref()
                    .is_some_and(|entry| entry.conversation == conversation_digest)
                    || line.task == task_digest
                    || line.task == conversation_digest;
                if !belongs {
                    continue;
                }
                line.settled = true;
                if line
                    .typed_entry
                    .as_ref()
                    .is_some_and(|entry| entry.may_have_entered)
                {
                    line.uncertain = true;
                    revoke |= line.targets(s.provider, &s.model);
                } else {
                    line.not_dispatched = true;
                }
                changed = true;
            }
            if revoke {
                s.auto_handoff = false;
                s.manual_unpriced_authorized = false;
                bump(s)?;
            }
            if changed {
                save(v, s)?;
            }
            Ok(())
        })
    }

    pub(crate) fn mark_manual_uncertain(&self) -> R<()> {
        self.mark_manual_uncertain_with_usage(None, None)
    }
    // A decoded but rejected reply may still carry real token counts. Keep
    // those counts while retaining the uncertain-outcome hold and revocation.
    pub(crate) fn mark_manual_uncertain_with_usage(
        &self,
        input: Option<u64>,
        output: Option<u64>,
    ) -> R<()> {
        if !self.manual_unpriced {
            return Err("Not a manual BYOK reservation".into());
        }
        mutate(&self.shared, |v, s| {
            if identity(v)? != self.owner {
                return Err("Wrong vault".into());
            }
            let line = s
                .manual_entries
                .get_mut(&self.attempt)
                .ok_or("Missing manual request")?;
            if line.settled || line.body != self.body {
                return Err("Manual request already finalized".into());
            }
            line.settled = true;
            line.uncertain = true;
            line.input_tokens = input;
            line.output_tokens = output;
            if line.targets(s.provider, &s.model) {
                let revoke = s.manual_unpriced_authorized;
                s.auto_handoff = false;
                s.manual_unpriced_authorized = false;
                if revoke {
                    bump(s)?;
                }
            }
            save(v, s)
        })
    }
    pub fn settle(&self, actual: u64) -> R<()> {
        if self.manual_unpriced {
            return Err("Manual BYOK has no priced settlement".into());
        }
        mutate(&self.shared, |v, s| {
            if identity(v)? != self.owner {
                return Err("Wrong vault".into());
            }
            let l = s.entries.get_mut(&self.attempt).ok_or("Missing hold")?;
            if l.settled || l.revision != self.revision || l.body != self.body {
                return Err("Already settled or superseded".into());
            }
            let over = actual > l.amount;
            l.settled = true;
            l.amount = actual;
            if over {
                s.assist_workflows = false;
                s.authorized = false;
                bump(s)?
            }
            save(v, s)?;
            if over {
                Err("Charge exceeded reservation; authorization suspended".into())
            } else {
                Ok(())
            }
        })
    }
}
impl wire::VaultBinding for Binding {
    fn credential(&self, t: Target) -> Result<reqwest::header::HeaderValue, wire::Error> {
        access(&self.shared, |v, s| {
            if t != self.provider.target() || !self.valid(v, s) {
                return Err("Grant invalid".into());
            }
            let key = s.credentials.get(&self.provider).ok_or("No key")?;
            let result = reqwest::header::HeaderValue::from_bytes(key);
            let mut h = result.map_err(|_| "Key invalid")?;
            h.set_sensitive(true);
            Ok(h)
        })
        .map_err(|_| wire::Error::Denied)
    }
}
// Review is not a reservation. Run the exact same checks again under the
// vault mutex when committing, since policy and spend can change in the dialog.
// A conversation can acquire an active-task id after a paid pre-step.
// Keep the existing debit key, but check both identities for unresolved
// attempts inside the same vault transaction as admission and reservation.
#[derive(Clone, Copy)]
pub(crate) struct BillingScope<'a> {
    pub task: &'a str,
    pub sibling: Option<&'a str>,
}
fn admission(
    v: &Vault,
    s: &State,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
    maximum: Option<u64>,
    task_limit: u64,
) -> R<(String, String, String, u64)> {
    let task = scope.task;
    let sibling = scope.sibling.map(|id| digest(id.as_bytes()));
    let amount = maximum.filter(|n| *n > 0).ok_or("Missing bounded price")?;
    if r.input_bytes() > 32768 || r.limit() > 4096 {
        let d = s.direct_limits.ok_or("Missing owner allowance")?;
        let rate = tariff::Tariff::current(snapshot.provider, &snapshot.model)
            .ok_or("Missing current rate")?;
        if r.input_bytes() > d.input_bytes as usize
            || r.limit() > d.output_tokens
            || !crate::smartbridge_route::fits_direct(
                option_env!("UNOONE_BRIDGE_CAPS_V1"),
                snapshot.provider,
                &snapshot.model,
                r.input_bytes(),
                r.limit(),
                None,
                false,
            )
            || rate.maximum(r.limit()) != Some(amount)
            || task_limit > rate.task_micro
        {
            return Err("Expanded allowance or price no longer matches".into());
        }
    }
    let body = digest(r.payload());
    if task.is_empty() || attempt.is_empty() || task.len() > 512 || attempt.len() > 512 {
        return Err("Missing or oversized identity".into());
    }
    let task = digest(task.as_bytes());
    let attempt = digest(format!("{task}:{attempt}").as_bytes());
    if identity(v)? != snapshot.vault_id
        || s.revision != snapshot.revision
        || s.mode == Mode::Local
        || !s.authorized
        || snapshot.provider.is_local()
        || !s.allows(snapshot.provider, &snapshot.model)
        || r.target() != snapshot.provider.target()
        || r.model() != snapshot.model
        || !s.credentials.contains_key(&snapshot.provider)
    {
        return Err("Provider not authorized".into());
    }
    check_archive(v, s, &attempt)?;
    if s.entries.contains_key(&attempt)
        || s.manual_entries.contains_key(&attempt)
        || s.entries.len().saturating_add(s.manual_entries.len()) >= 2048
    {
        return Err("Duplicate attempt or ledger full".into());
    }
    let mut sum = amount;
    let mut sub = amount;
    for l in s.entries.values() {
        sum = sum.checked_add(l.amount).ok_or("Budget overflow")?;
        if (!l.settled || l.pending_effect) && (l.task == task || sibling.as_ref() == Some(&l.task))
        {
            return Err("Reconcile the previous attempt".into());
        }
        if l.task == task {
            sub = sub.checked_add(l.amount).ok_or("Task budget overflow")?
        }
    }
    if sum > s.limit || sub > task_limit {
        return Err("Budget exhausted".into());
    }
    Ok((task, attempt, body, amount))
}
// Stable across gateway/session replacement; never derive this from a retry.
pub(crate) const STEP_KEY: &str = "step:single-draft:v1";

pub(crate) fn unused_step(shared: &Shared, owner: &str, task: &str) -> R<()> {
    let key = digest(format!("{}:{STEP_KEY}", digest(task.as_bytes())).as_bytes());
    access(shared, |v, s| {
        if identity(v)? != owner || s.entries.contains_key(&key) {
            return Err("Step already attempted or owner changed".into());
        }
        Ok(())
    })
}

pub(crate) fn finish_step(
    shared: &Shared,
    owner: &str,
    task: &str,
    revision: u64,
    body: &str,
) -> R<()> {
    let key = digest(format!("{}:{STEP_KEY}", digest(task.as_bytes())).as_bytes());
    mutate(shared, |v, s| {
        if identity(v)? != owner || s.revision != revision {
            return Err("Stale step".into());
        }
        let line = s.entries.get_mut(&key).ok_or("Missing step")?;
        if !line.pending_effect || !line.settled || line.body != body || line.revision != revision {
            return Err("Unresolved step".into());
        }
        line.pending_effect = false;
        save(v, s)
    })
}

pub(crate) fn can_reserve(
    shared: &Shared,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
    maximum: u64,
    task_limit: u64,
) -> R<()> {
    access(shared, |v, s| {
        admission(v, s, snapshot, scope, attempt, r, Some(maximum), task_limit).map(|_| ())
    })
}
/// One account-wide ceiling in micro-USD until explicitly changed. Per-task cap
/// supplied by trusted host. Uncertain cost never releases a reservation.
pub(crate) fn reserve_linked(
    shared: &Shared,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
    maximum: Option<u64>,
    task_limit: u64,
) -> R<Binding> {
    mutate(shared, |v, s| {
        let pending_effect = attempt == STEP_KEY;
        let (task, attempt, body, amount) =
            admission(v, s, snapshot, scope, attempt, r, maximum, task_limit)?;
        s.entries.insert(
            attempt.clone(),
            Line {
                task,
                provider: snapshot.provider,
                model: snapshot.model.clone(),
                amount,
                settled: false,
                pending_effect,
                revision: s.revision,
                body: body.clone(),
            },
        );
        save(v, s)?;
        Ok(Binding {
            shared: shared.clone(),
            owner: snapshot.vault_id.clone(),
            revision: s.revision,
            provider: snapshot.provider,
            model: snapshot.model.clone(),
            manual_unpriced: false,
            attempt,
            body,
        })
    })
}

fn manual_admission(
    v: &Vault,
    s: &State,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
) -> R<(String, String, String)> {
    let sibling = scope.sibling.map(|id| digest(id.as_bytes()));
    if scope.task.is_empty() || attempt.is_empty() || scope.task.len() > 512 || attempt.len() > 512
    {
        return Err("Missing or oversized identity".into());
    }
    let task = digest(scope.task.as_bytes());
    let plan = attempt.starts_with("plan:");
    let attempt = digest(format!("{task}:{attempt}").as_bytes());
    check_archive(v, s, &attempt)?;
    if identity(v)? != snapshot.vault_id
        || s.revision != snapshot.revision
        || !snapshot.provider.chat_cloud()
        || s.mode == Mode::Local
        || s.permission != Permission::AskFirst
        || !s.manual_unpriced_authorized
        || s.authorized
        || s.manual_provider != Some(snapshot.provider)
        || s.manual_model != snapshot.model
        || snapshot.provider.is_local()
        || !s.credentials.contains_key(&snapshot.provider)
        || r.target() != snapshot.provider.target()
        || r.model() != snapshot.model
        || !(if plan {
            s.mode == Mode::Hybrid
                && s.auto_handoff
                && snapshot.auto_handoff
                && !s.assist_workflows
                && !s.assist_extended
                && s.additional.is_empty()
                && crate::smartbridge_route::fits_profile(
                    option_env!("UNOONE_BRIDGE_CAPS_V1"),
                    snapshot.provider,
                    &snapshot.model,
                    crate::smartbridge_route::Lane::Advisory,
                    r.input_bytes(),
                    r.limit(),
                )
        } else {
            crate::smartbridge_route::fits_byok(
                option_env!("UNOONE_BRIDGE_CAPS_V1"),
                snapshot.provider,
                &snapshot.model,
                r.input_bytes(),
                r.limit(),
            )
        })
        || r.input_bytes() > s.manual_input_bytes_limit as usize
        || (s.manual_output_token_limit != 0
            && (r.limit() == 0 || r.limit() > s.manual_output_token_limit))
        || (plan && r.limit() == 0)
    {
        return Err("Manual BYOK limits, model binding or authorization no longer match".into());
    }
    if s.entries.contains_key(&attempt)
        || s.manual_entries.contains_key(&attempt)
        || (s.entries.len().saturating_add(s.manual_entries.len()) >= 2048
            && !s.manual_entries.values().any(|l| archivable(s, l)))
    {
        return Err("Duplicate attempt or ledger full".into());
    }
    let same_scope = |line: &ManualLine| {
        line.task == task || sibling.as_ref() == Some(&line.task)
    };
    let same_provider_model = |line: &ManualLine| {
        line.provider == snapshot.provider && line.model == snapshot.model
    };
    if s.entries.values().any(|line| {
        (!line.settled || line.pending_effect)
            && (line.task == task || sibling.as_ref() == Some(&line.task))
    }) || s.manual_entries.values().any(|line| {
        (!line.settled && (same_scope(line) || same_provider_model(line)))
            || (line.needs_review() && same_provider_model(line))
    })
    {
        return Err("Reconcile the previous attempt".into());
    }
    Ok((task, attempt, digest(r.payload())))
}

pub(crate) fn can_reserve_manual(
    shared: &Shared,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
) -> R<()> {
    access(shared, |v, s| {
        manual_admission(v, s, snapshot, scope, attempt, r).map(|_| ())
    })
}

/// The one-shot image review is bound to the selected chat policy and a
/// concrete image model. It has no text output token ceiling. Keep the same
/// durable uncertain-attempt and usage accounting as ordinary BYOK calls.
#[cfg(feature="smartbridge")]
pub(crate) fn reserve_reviewed_image(
    shared:&Shared, snapshot:&View, model:&str, payload:&[u8], prompt:&str, live:impl Fn()->bool,
)->R<Binding>{
    mutate(shared,|v,s|{
        let now=view(v,s)?;
        if !live() || now.vault_id!=snapshot.vault_id || now.revision!=snapshot.revision
            || now.model!=snapshot.model || now.provider!=Provider::Openrouter || now.mode!=snapshot.mode
            || !manual_image_scope(&now) || s.manual_provider != Some(Provider::Openrouter)
            || s.manual_model != now.model || !s.credentials.contains_key(&Provider::Openrouter)
            || !wire::model_id(model) || prompt.trim().is_empty() || prohibits_remote(prompt)
            || prompt.len()>8192 || payload.len()>now.manual_input_bytes_limit as usize
            || s.manual_entries.values().any(|l| !l.settled && l.provider == Provider::Openrouter && l.model == model)
            || s.manual_entries.values().any(|l| l.needs_review() && l.targets(Provider::Openrouter, model))
            || s.entries.values().any(|l|!l.settled || l.pending_effect) {
            return Err("Image authorization, request limits or unresolved usage changed. Nothing sent.".into());
        }
        let data:serde_json::Value=serde_json::from_slice(payload).map_err(|_|"Invalid image review")?;
        let n=data["n"].as_u64().and_then(|n|u8::try_from(n).ok()).ok_or("Invalid image count")?;
        let expected=wire::image_body(model,prompt,data["aspect_ratio"].as_str(),data["resolution"].as_str(),n)
            .map_err(|_|"Invalid image review")?;
        if serde_json::to_vec(&expected).map_err(|_|"Invalid image review")? != payload {
            return Err("Image request changed since review".into());
        }
        let task=digest(format!("image:{}",uuid::Uuid::new_v4()).as_bytes());
        let attempt=digest(format!("{task}:once").as_bytes());
        check_archive(v,s,&attempt)?;
        if s.manual_entries.contains_key(&attempt) || s.entries.contains_key(&attempt) {
            return Err("Image attempt already exists".into());
        }
        while s.manual_entries.len()>=ACTIVE_ROWS || s.entries.len()+s.manual_entries.len()>=2048
            || (!s.manual_entries.is_empty() && root_size(s)?>RECORD_LIMIT-4096) {
            compact(v,s)?;
        }
        let body=digest(payload);
        let caps=ManualCaps{input_bytes_limit:8192,input_token_limit:0,output_token_limit:0,
            request_limit:None,requests_used:now.manual_requests_used};
        s.manual_entries.insert(attempt.clone(),ManualLine{
            task,provider:Provider::Openrouter,model:model.into(),body:body.clone(),revision:s.revision,
            generation:s.manual_generation,caps,request_output_limit:0,provider_default:true,
            settled:false,uncertain:false,charge_reviewed:false,not_dispatched:false,typed_entry:None,input_tokens:None,output_tokens:None,
        });
        if !live(){return Err("Image request stopped before dispatch".into())}
        save(v,s)?;
        Ok(Binding{shared:shared.clone(),owner:now.vault_id,revision:s.revision,provider:Provider::Openrouter,
            model:model.into(),manual_unpriced:true,attempt,body})
    })
}

pub(crate) fn reserve_manual_linked(
    shared: &Shared,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
) -> R<Binding> {
    reserve_manual_linked_conversation(shared, snapshot, scope, attempt, r, None)
}

pub(crate) fn reserve_manual_linked_conversation(
    shared: &Shared,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
    conversation: Option<&str>,
) -> R<Binding> {
    mutate(shared, |v, s| {
        reserve_manual_in_transaction(v, s, shared, snapshot, scope, attempt, r, conversation)
    })
}

fn reserve_manual_in_transaction(
    v: &mut Vault,
    s: &mut State,
    shared: &Shared,
    snapshot: &View,
    scope: BillingScope<'_>,
    attempt: &str,
    r: &wire::Prepared,
    typed_conversation: Option<&str>,
) -> R<Binding> {
    let (task, attempt, body) = manual_admission(v, s, snapshot, scope, attempt, r)?;
    // Copy-on-write: archive/read back settled rows before one atomic root save.
    // Leave room for one new line even when old priced receipts dominate.
    while s.manual_entries.len() >= ACTIVE_ROWS
        || s.entries.len() + s.manual_entries.len() >= 2048
        || (!s.manual_entries.is_empty() && root_size(s)? > RECORD_LIMIT - 4096)
    {
        compact(v, s)?;
    }
    if s.entries.len() + s.manual_entries.len() >= 2048 {
        return Err("Active ledger full".into());
    }
    let generation = s.manual_generation;
    let caps = ManualCaps {
        input_bytes_limit: s.manual_input_bytes_limit,
        input_token_limit: s.manual_input_token_limit,
        output_token_limit: s.manual_output_token_limit,
        request_limit: None,
        requests_used: s.archived_usage.requests.saturating_add(
            s.manual_entries
                .values()
                .filter(|line| line.generation == generation)
                .count() as u64,
        ),
    };
    s.manual_entries.insert(
        attempt.clone(),
        ManualLine {
            task,
            provider: snapshot.provider,
            model: snapshot.model.clone(),
            body: body.clone(),
            revision: s.revision,
            generation,
            caps,
            request_output_limit: r.limit(),
            provider_default: r.limit() == 0,
            settled: false,
            uncertain: false,
            charge_reviewed: false,
            not_dispatched: false,
            typed_entry: typed_conversation.map(|c| TypedEntry { conversation: digest(c.as_bytes()), may_have_entered: false }),
            input_tokens: None,
            output_tokens: None,
        },
    );
    save(v, s)?;
    Ok(Binding {
        shared: shared.clone(),
        owner: snapshot.vault_id.clone(),
        revision: s.revision,
        provider: snapshot.provider,
        model: snapshot.model.clone(),
        manual_unpriced: true,
        attempt,
        body,
    })
}

#[cfg(feature = "smartbridge")]
pub(crate) fn reserve_reviewed_cloud_first(
    shared: &Shared,
    approval: &crate::smartbridge_engine::scoped_authority::NativeApproval,
    round: &wire::tool_wire::Round<wire::tool_wire::First>,
    lock_epoch: &std::sync::atomic::AtomicU64,
    cancel: &inbharat_harness_core::CancellationToken,
) -> R<crate::smartbridge_engine::scoped_authority::HeldFirstRound> {
    let mut guard = shared.lock().map_err(|_| "Vault unavailable")?;
    let v = guard.as_mut().ok_or("Vault locked")?;
    let (pending, worker) = crate::active_task::journal08::reserve_cloud_first_with_effect_inventory(v, &round.scope().conversation, |v| {
        let mut s = load(v)?;
        if s.mode != Mode::Cloud {
            return Err("Cloud mode changed; no reservation".into());
        }
        let (snapshot, task, attempt) = approval.check_in_transaction(v, round, lock_epoch, cancel)?;
        // Do not turn acknowledgment of a possible charge into clearance of
        // an ambiguous typed action. G05 does not map legacy attempts.
        if s.receipt_head.is_some() || s.manual_entries.values().any(|line| line.uncertain)
            || s.entries.values().any(|line| !line.settled || line.pending_effect)
        {
            return Err("Prior provider outcome needs reconciliation; no reservation".into());
        }
        let parent = format!("conversation:{}", round.scope().conversation);
        reserve_manual_in_transaction(v, &mut s, shared, snapshot,
            BillingScope { task, sibling: Some(&parent) }, attempt, round.prepared(), Some(&round.scope().conversation))
    })?;
    Ok(crate::smartbridge_engine::scoped_authority::HeldFirstRound::from_store(pending, worker))
}
// Runs only under the exact conversation worker and shared transaction.
// A previous process must have released the same OS lock. The encrypted
// pre-entry marker is evidence; missing/legacy markers are not.
#[cfg(feature = "smartbridge")]
fn recover_scoped_unentered(v: &mut Vault, s: &mut State, conversation: &str) -> R<()> {
    let conversation = digest(conversation.as_bytes());
    let mut retired = Vec::new();
    for (attempt, line) in &mut s.manual_entries {
        if !line.settled && !line.uncertain && line.typed_entry.as_ref().is_some_and(|mark| {
            mark.conversation == conversation && !mark.may_have_entered
        }) {
            line.settled = true;
            line.not_dispatched = true;
            retired.push(attempt.clone());
        }
    }
    if !retired.is_empty() {
        save(v,s)?;
        let observed = load(v)?;
        if !retired.iter().all(|attempt| observed.manual_entries.get(attempt).is_some_and(|line| line.settled && line.not_dispatched && !line.uncertain)) {
            return Err("Unentered attempt retirement not durably readable".into());
        }
    }
    Ok(())
}

#[cfg(feature = "smartbridge")]
pub(crate) fn reserve_voted_cloud_first(
    shared: &Shared, round: &wire::tool_wire::Round<wire::tool_wire::First>,
    build: impl FnOnce(&mut Vault) -> R<crate::smartbridge_engine::scoped_authority::NativeApproval>,
    epoch: &std::sync::atomic::AtomicU64, cancel: &inbharat_harness_core::CancellationToken,
) -> R<(crate::smartbridge_engine::scoped_authority::NativeApproval, crate::smartbridge_engine::scoped_authority::HeldFirstRound)> {
    let mut guard = shared.lock().map_err(|_| "Vault unavailable")?;
    let v = guard.as_mut().ok_or("Vault locked")?;
    let ((approval, pending), worker) = crate::active_task::journal08::reserve_cloud_first_with_effect_inventory(v,&round.scope().conversation,|v| {
        let mut s = load(v)?;
        if s.mode != Mode::Cloud { return Err("Cloud mode changed".into()); }
        recover_scoped_unentered(v,&mut s,&round.scope().conversation)?;
        if s.mode != Mode::Cloud
            || s.manual_entries.values().any(|line| !line.settled || line.uncertain)
            || s.entries.values().any(|line| !line.settled || line.pending_effect) {
            return Err("Prior provider outcome needs reconciliation or mode changed".into());
        }
        let mut next = s.receipt_head.clone();
        while let Some(link) = next {
            let page = read_page(v, &link)?;
            if page.rows.values().any(|line| line.uncertain) {
                return Err("Archived provider outcome needs reconciliation".into());
            }
            next = page.previous;
        }
        let approval = build(v)?;
        let parent = format!("conversation:{}",round.scope().conversation);
        let reserved = (|| {
            let (snapshot, task, attempt) = approval.check_in_transaction(v,round,epoch,cancel)?;
            reserve_manual_in_transaction(v,&mut s,shared,snapshot,BillingScope{task,sibling:Some(&parent)},attempt,round.prepared(),Some(&round.scope().conversation))
        })();
        match reserved {
            Ok(pending) => Ok((approval,pending)),
            Err(err) => {
                // No egress capability escaped. Never delete/provider-settle
                // any potentially persisted pending receipt on this error.
                approval.retire_in_transaction(v)?;
                Err(err)
            }
        }
    })?;
    Ok((approval,crate::smartbridge_engine::scoped_authority::HeldFirstRound::from_store(pending,worker)))
}

#[cfg(test)]
pub fn reserve(
    shared: &Shared,
    snapshot: &View,
    task: &str,
    attempt: &str,
    r: &wire::Prepared,
    maximum: Option<u64>,
    task_limit: u64,
) -> R<Binding> {
    reserve_linked(
        shared,
        snapshot,
        BillingScope {
            task,
            sibling: None,
        },
        attempt,
        r,
        maximum,
        task_limit,
    )
}
// Opaque comparison value, not authority. Never serialize the Vault ID.
pub(crate) fn setup_snapshot(owner: &str, epoch: u64, revision: u64) -> String {
    static SALT: std::sync::OnceLock<uuid::Uuid> = std::sync::OnceLock::new();
    let salt = SALT.get_or_init(uuid::Uuid::new_v4);
    digest(format!("{salt}:{epoch}:{revision}:{owner}").as_bytes())
}

pub fn settings_checked(
    shared: &Shared,
    request: Request,
    epoch: u64,
    expected: Option<&str>,
    check: impl FnOnce() -> R<()>,
) -> R<View> {
    settings_checked_with_ticket(shared, request, epoch, expected, None, check)
}

pub(crate) fn settings_checked_with_ticket(
    shared: &Shared,
    request: Request,
    epoch: u64,
    expected: Option<&str>,
    ticket: Option<&str>,
    check: impl FnOnce() -> R<()>,
) -> R<View> {
    let read_only = matches!(&request, Request::View);
    let operation = |v: &mut Vault, s: &mut State| {
        check()?;
        // A stale webview cannot activate the retired priced lane. Local reset is allowed.
        if let Request::Configure {
            mode, authorized, ..
        } = &request
        {
            if *mode != Mode::Local || *authorized {
                return Err("Choose a connected provider and use it in Chat".into());
            }
        }
        if expected.is_some()
            || matches!(
                &request,
                Request::ManualUnpriced {
                    authorized: true,
                    ..
                } | Request::UseInChat { .. }
            )
        {
            let current = setup_snapshot(&identity(v)?, epoch, s.revision);
            if expected != Some(current.as_str()) {
                return Err("Provider or Vault changed. Reload before authorizing.".into());
            }
        }
        apply_checked(v, s, request, expected.unwrap_or_default(), ticket)
    };
    if read_only { access(shared, operation) } else { mutate(shared, operation) }
}

/// A veto can narrow routing only. Never infer cloud consent from text.
/// Match whole normalized words, including typographic apostrophes and dashes.
pub(crate) fn prohibits_remote(raw: &str) -> bool {
    let lower = raw.to_lowercase();
    let words: Vec<_> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let normalized = format!(" {} ", words.join(" "));
    [
        "local only",
        "only local",
        "locally only",
        "only locally",
        "stay local",
        "keep local",
        "keep this local",
        "keep it local",
        "do this locally",
        "run locally",
        "offline",
        "on device only",
        "no cloud",
        "never use cloud",
        "never use the cloud",
        "without cloud",
        "without the cloud",
        "without using cloud",
        "without using the cloud",
        "no remote",
        "no external",
        "no network",
        "do not send",
        "don t send",
        "dont send",
        "never send",
        "do not upload",
        "don t upload",
        "don t use cloud",
        "don t use the cloud",
        "do not use cloud",
        "do not use the cloud",
        "do not share",
        "don t share",
        "never share",
        "without sending",
        "without uploading",
    ]
    .iter()
    .any(|p| normalized.contains(&format!(" {p} ")))
}
#[cfg(test)]
mod privacy_veto {
    #[test]
    fn whitespace_case_punctuation_and_word_boundaries() {
        for q in [
            "LOCAL—ONLY",
            "Please don’t send this",
            "without\nusing the cloud",
            "ON-device only",
            "keep this local.",
            "run locally",
            "No   cloud!",
        ] {
            assert!(super::prohibits_remote(q), "{q}");
        }
        for q in [
            "localization project",
            "cloud report",
            "offlineable",
            "local model comparison",
        ] {
            assert!(!super::prohibits_remote(q), "{q}");
        }
    }
}

pub(crate) fn return_to_local(
    shared: &Shared,
    expected: &View,
    current: impl FnOnce() -> bool,
) -> R<()> {
    mutate(shared, |v, s| {
        if !current()
            || identity(v)? != expected.vault_id
            || s.revision != expected.revision
            || expected.mode != s.mode
        {
            return Err("Policy or Vault changed. Review the current mode again.".into());
        }
        if s.mode == Mode::Local {
            return Ok(());
        }
        s.mode = Mode::Local;
        s.authorized = false;
        s.auto_handoff = false;
        s.manual_unpriced_authorized = false;
        s.manual_provider = None;
        s.manual_model.clear();
        s.assist_extended = false;
        s.assist_workflows = false;
        s.additional.clear();
        s.permission = Permission::default();
        bump(s)?;
        save(v, s)
    })
}

pub(crate) fn revoke_local_bound(
    shared: &Shared,
    expected: &View,
    provider: Provider,
    current: impl FnOnce() -> bool,
) -> R<()> {
    mutate(shared, |v, s| {
        if !current()
            || identity(v)? != expected.vault_id
            || s.revision != expected.revision
            || !s.credentials.contains_key(&provider)
        {
            return Err("Provider or Vault changed. Review the current state again.".into());
        }
        apply(v, s, Request::Revoke { provider }).map(|_| ())
    })
}

#[cfg(test)]
mod manual_byok_contract_tests {
    use super::*;

    #[test]
    fn legacy_manual_action_validates_bytes_and_output_not_count() {
        assert!(valid_manual_caps(1, 1, 1, 1));
        assert!(valid_manual_caps(
            MANUAL_MAX_INPUT_BYTES,
            MANUAL_MAX_INPUT_TOKENS,
            MANUAL_MAX_OUTPUT_TOKENS,
            0
        ));
        assert!(!valid_manual_caps(0, 1, 1, 1));
        assert!(!valid_manual_caps(MANUAL_MAX_INPUT_BYTES + 1, 1, 1, 1));
        assert!(!valid_manual_caps(1, MANUAL_MAX_INPUT_TOKENS + 1, 1, 1));
        assert!(!valid_manual_caps(1, 1, MANUAL_MAX_OUTPUT_TOKENS + 1, 1));
        assert!(valid_manual_caps(1, 1, 1, 11));
    }

    #[test]
    fn ollama_cloud_is_distinct_in_settings_and_routing() {
        for (p, id, hosted) in [
            (Provider::Ollama, "ollama", false),
            (Provider::OllamaCloud, "ollama_cloud", true),
        ] {
            assert_eq!(serde_json::to_value(p).unwrap(), serde_json::json!(id));
            assert_eq!(
                serde_json::from_value::<Provider>(serde_json::json!(id)).unwrap(),
                p
            );
            assert_eq!(p.chat_cloud(), hosted);
            assert_eq!(p.needs_key(), hosted);
            assert_eq!(p.is_local(), !hosted);
            assert_eq!(
                p.target(),
                if hosted {
                    Target::OllamaCloud
                } else {
                    Target::OllamaLocal
                }
            );
        }
    }
    #[test]
    fn older_encrypted_state_shape_defaults_manual_lane_off() {
        let old = serde_json::json!({
            "revision": 3,
            "mode": "local",
            "provider": "openrouter",
            "model": "",
            "authorized": false,
            "limit": 0,
            "additional": [],
            "entries": {},
            "credentials": {}
        });
        let state: State = serde_json::from_value(old).unwrap();
        assert!(!state.manual_unpriced_authorized);
        assert!(state.manual_entries.is_empty());
        assert_eq!(state.manual_generation, 0);
    }

    #[test]
    fn rejected_decoded_reply_retains_known_usage_and_blocks_replay() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("disposable-vault");
        Vault::create(&root, b"synthetic-test-only-vault").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"synthetic-test-only-vault").unwrap();
        let shared = Arc::new(Mutex::new(Some(vault)));
        let provider = Provider::OllamaCloud;
        provision(
            &shared,
            &settings(&shared, Request::View).unwrap(),
            provider,
            "fixture",
            &mut [b'X'; 32],
            || Ok(()),
        )
        .unwrap();
        let active = settings(
            &shared,
            Request::UseInChat {
                mode: Mode::Cloud,
                provider,
                model: "fixture".into(),
                listing_id: "fixture".into(),
                auto_handoff: false,
                tool_support: None,
                acknowledge_uncertain: false,
            },
        )
        .unwrap();
        let scope = || BillingScope {
            task: "conversation:fixture",
            sibling: None,
        };
        let request =
            wire::Prepared::direct(provider.target(), "fixture", "public request", 64).unwrap();
        let binding =
            reserve_manual_linked(&shared, &active, scope(), "rejected-reply", &request).unwrap();
        binding
            .mark_manual_uncertain_with_usage(Some(62), Some(11_537))
            .unwrap();
        let view = settings(&shared, Request::View).unwrap();
        assert_eq!(
            (
                view.manual_input_tokens_used,
                view.manual_output_tokens_used
            ),
            (62, 11_537)
        );
        assert_eq!(
            (
                view.manual_usage_unknown_requests,
                view.manual_uncertain_unacknowledged
            ),
            (0, 1)
        );
        assert!(!view.manual_unpriced_authorized);
        assert!(can_reserve_manual(&shared, &view, scope(), "rejected-reply", &request).is_err());
        {
            let mut slot = shared.lock().unwrap();
            slot.as_mut().unwrap().lock().unwrap();
            let mut reopened = Vault::open(&root).unwrap();
            reopened.unlock(b"synthetic-test-only-vault").unwrap();
            *slot = Some(reopened);
        }
        let persisted = settings(&shared, Request::View).unwrap();
        assert_eq!(
            (
                persisted.manual_input_tokens_used,
                persisted.manual_output_tokens_used
            ),
            (62, 11_537)
        );
        assert_eq!(persisted.manual_uncertain_unacknowledged, 1);
    }

    #[test]
    fn empty_completion_usage_settles_without_uncertain_hold() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("disposable-vault");
        Vault::create(&root, b"synthetic-test-only-vault").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"synthetic-test-only-vault").unwrap();
        let shared = Arc::new(Mutex::new(Some(vault)));
        let provider = Provider::OllamaCloud;
        provision(
            &shared,
            &settings(&shared, Request::View).unwrap(),
            provider,
            "fixture",
            &mut [b'X'; 32],
            || Ok(()),
        )
        .unwrap();
        let active = settings(
            &shared,
            Request::UseInChat {
                mode: Mode::Cloud,
                provider,
                model: "fixture".into(),
                listing_id: "fixture".into(),
                auto_handoff: false,
                tool_support: None,
                acknowledge_uncertain: false,
            },
        )
        .unwrap();
        let scope = || BillingScope {
            task: "conversation:fixture",
            sibling: None,
        };
        let request =
            wire::Prepared::direct(provider.target(), "fixture", "public request", 64).unwrap();
        let binding =
            reserve_manual_linked(&shared, &active, scope(), "empty-reply", &request).unwrap();
        binding.record_manual_usage(Some(13), Some(0)).unwrap();
        let view = settings(&shared, Request::View).unwrap();
        assert_eq!(
            (
                view.manual_requests_used,
                view.manual_input_tokens_used,
                view.manual_output_tokens_used
            ),
            (1, 13, 0)
        );
        assert_eq!(view.manual_uncertain_unacknowledged, 0);
        assert_eq!(view.manual_unsettled, 0);
        assert!(view.manual_unpriced_authorized);
        assert!(can_reserve_manual(&shared, &view, scope(), "empty-reply", &request).is_err());
        assert!(can_reserve_manual(&shared, &view, scope(), "next-reply", &request).is_ok());
    }

    #[test]
    fn uncertain_provider_does_not_block_other_provider() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("disposable-vault");
        Vault::create(&root, b"synthetic-test-only-vault").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"synthetic-test-only-vault").unwrap();
        let shared = Arc::new(Mutex::new(Some(vault)));
        let open = Provider::Openrouter;
        let ollama = Provider::OllamaCloud;
        provision(
            &shared,
            &settings(&shared, Request::View).unwrap(),
            open,
            "fixture-open",
            &mut [b'X'; 32],
            || Ok(()),
        )
        .unwrap();
        provision(
            &shared,
            &settings(&shared, Request::View).unwrap(),
            ollama,
            "fixture-ollama",
            &mut [b'Y'; 32],
            || Ok(()),
        )
        .unwrap();
        let open_view = settings(
            &shared,
            Request::UseInChat {
                mode: Mode::Cloud,
                provider: open,
                model: "fixture-open".into(),
                listing_id: "fixture-open".into(),
                auto_handoff: false,
                tool_support: None,
                acknowledge_uncertain: false,
            },
        )
        .unwrap();
        let scope = || BillingScope {
            task: "conversation:fixture",
            sibling: None,
        };
        let open_request =
            wire::Prepared::direct(open.target(), "fixture-open", "public request", 64).unwrap();
        let binding =
            reserve_manual_linked(&shared, &open_view, scope(), "open-attempt", &open_request)
                .unwrap();
        binding.mark_manual_uncertain().unwrap();
        let open_after = settings(&shared, Request::View).unwrap();
        assert_eq!(open_after.manual_uncertain_selected, 1);
        assert!(!manual_selected_scope(&open_after));
        assert!(!manual_cloud_candidate(&open_after, "hi"));
        let ollama_view = settings(
            &shared,
            Request::UseInChat {
                mode: Mode::Cloud,
                provider: ollama,
                model: "fixture-ollama".into(),
                listing_id: "fixture-ollama".into(),
                auto_handoff: false,
                tool_support: None,
                acknowledge_uncertain: false,
            },
        )
        .unwrap();
        assert_eq!(ollama_view.manual_uncertain_selected, 0);
        assert!(manual_selected_scope(&ollama_view));
        assert!(manual_cloud_candidate(&ollama_view, "hi"));
        let ollama_request =
            wire::Prepared::direct(ollama.target(), "fixture-ollama", "public request", 64)
                .unwrap();
        assert!(can_reserve_manual(
            &shared,
            &ollama_view,
            scope(),
            "ollama-attempt",
            &ollama_request
        )
        .is_ok());
    }

    #[test]
    fn new_task_in_same_chat_is_not_blocked_by_old_task_hold() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("disposable-vault");
        Vault::create(&root, b"synthetic-test-only-vault").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"synthetic-test-only-vault").unwrap();
        let shared = Arc::new(Mutex::new(Some(vault)));
        let provider = Provider::OllamaCloud;
        provision(
            &shared,
            &settings(&shared, Request::View).unwrap(),
            provider,
            "fixture",
            &mut [b'X'; 32],
            || Ok(()),
        )
        .unwrap();
        let view = settings(
            &shared,
            Request::UseInChat {
                mode: Mode::Hybrid,
                provider,
                model: "fixture".into(),
                listing_id: "fixture".into(),
                auto_handoff: true,
                tool_support: None,
                acknowledge_uncertain: false,
            },
        )
        .unwrap();
        let old_scope = BillingScope {
            task: "conversation:fixture",
            sibling: None,
        };
        let request =
            wire::Prepared::direct(provider.target(), "fixture", "public request", 64).unwrap();
        let binding =
            reserve_manual_linked(&shared, &view, old_scope, "old-attempt", &request).unwrap();
        binding.mark_manual_uncertain().unwrap();
        assert!(executor_view(&shared, old_scope).is_err());
        let new_scope = BillingScope {
            task: "new-task-id",
            sibling: None,
        };
        assert!(executor_view(&shared, new_scope).is_ok());
    }

    #[test]
    fn manual_action_has_explicit_wire_name_and_uncertain_usage_ack() {
        let request: Request = serde_json::from_value(serde_json::json!({
            "action": "manual_unpriced",
            "expected_revision": 7,
            "provider": "mistral",
            "model": "mistral-test",
            "authorized": true,
            "input_bytes_limit": 8192,
            "input_token_limit": 2048,
            "output_token_limit": 512,
            "request_limit": 3,
            "acknowledge_uncertain": false
        }))
        .unwrap();
        assert!(matches!(
            request,
            Request::ManualUnpriced {
                provider: Provider::Mistral,
                ..
            }
        ));
    }
}

#[cfg(test)]
mod continuous_receipt_tests {
    use super::*;
    #[test]
    fn missing_provider_usage_is_unknown_telemetry_and_preserves_partial_counts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        Vault::create(&root, b"synthetic-test-only-vault").unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(b"synthetic-test-only-vault").unwrap();
            v
        };
        let shared = Arc::new(Mutex::new(Some(open())));
        let get = || settings(&shared, Request::View).unwrap();
        let provider = Provider::Openrouter;
        provision(
            &shared,
            &get(),
            provider,
            None::<&str>,
            &mut [b'X'; 32],
            || Ok(()),
        )
        .unwrap();
        let active = settings(
            &shared,
            Request::UseInChat {
                mode: Mode::Cloud,
                provider,
                model: "fixture".into(),
                listing_id: "offline".into(),
                acknowledge_uncertain: false,
                auto_handoff: false,
                tool_support: None,
            },
        )
        .unwrap();
        let request =
            wire::Prepared::direct(provider.target(), "fixture", "synthetic usage fixture", 64)
                .unwrap();
        let first = reserve_manual_linked(
            &shared,
            &active,
            BillingScope {
                task: "usage-fixture",
                sibling: None,
            },
            "partial-output",
            &request,
        )
        .unwrap();
        first.record_manual_usage(None, Some(9)).unwrap();
        let second = reserve_manual_linked(
            &shared,
            &active,
            BillingScope {
                task: "usage-fixture",
                sibling: None,
            },
            "partial-input",
            &request,
        )
        .unwrap();
        second.record_manual_usage(Some(4), None).unwrap();
        let third = reserve_manual_linked(
            &shared,
            &active,
            BillingScope {
                task: "usage-fixture",
                sibling: None,
            },
            "reported-zero",
            &request,
        )
        .unwrap();
        third.record_manual_usage(Some(0), Some(0)).unwrap();
        let after = get();
        assert!(after.manual_unpriced_authorized);
        assert_eq!(after.manual_uncertain_unacknowledged, 0);
        assert_eq!(after.manual_requests_used, 3);
        assert_eq!(
            (
                after.manual_input_tokens_used,
                after.manual_output_tokens_used
            ),
            (4, 9)
        );
        assert_eq!(after.manual_usage_unknown_requests, 2);
    }

    #[test]
    fn quota_free_vault_rollover_reopen_and_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        Vault::create(&root, b"synthetic-test-only-vault").unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(b"synthetic-test-only-vault").unwrap();
            v
        };
        let shared = Arc::new(Mutex::new(Some(open())));
        let get = || settings(&shared, Request::View).unwrap();
        let provider = Provider::Openrouter;
        provision(
            &shared,
            &get(),
            provider,
            None::<&str>,
            &mut [b'X'; 32],
            || Ok(()),
        )
        .unwrap();
        let enable = || {
            settings(
                &shared,
                Request::UseInChat {
                    mode: Mode::Cloud,
                    provider,
                    model: "fixture".into(),
                    listing_id: "offline".into(),
                    acknowledge_uncertain: false,
                    auto_handoff: false,
                    tool_support: None,
                },
            )
            .unwrap()
        };
        let active = enable();
        assert!(active.continuous_byok);
        let p =
            wire::Prepared::direct(provider.target(), "fixture", &"x".repeat(40000), 0).unwrap();
        let scope = || BillingScope {
            task: "fixture-task",
            sibling: None,
        };
        for i in 0..12 {
            let b = reserve_manual_linked(&shared, &active, scope(), &format!("attempt-{i}"), &p)
                .unwrap();
            assert!(b.current());
            b.record_manual_usage(Some(40001), Some(35000)).unwrap();
            assert!(!b.current());
        }
        assert_eq!(get().manual_requests_used, 12);
        // Seed synthetic settled rows in batches, using production serialization
        // and page writes, not 2048 simulated HTTP exchanges.
        access(&shared, |v, s| {
            let template = serde_json::to_vec(s.manual_entries.values().next().unwrap()).unwrap();
            for i in 12..2050 {
                if s.manual_entries.len() >= ACTIVE_ROWS {
                    compact(v, s)?;
                }
                let id = digest(format!("{}:attempt-{i}", digest(b"fixture-task")).as_bytes());
                assert!(s
                    .manual_entries
                    .insert(id, serde_json::from_slice(&template).unwrap())
                    .is_none());
            }
            save(v, s)
        })
        .unwrap();
        // Simulate interruption after an archive page write, before publishing its pointer.
        access(&shared, |v, s| compact(v, s)).unwrap();
        assert_eq!(get().manual_requests_used, 2050);
        let b = reserve_manual_linked(&shared, &active, scope(), "after-2050", &p).unwrap();
        b.record_manual_usage(Some(40001), Some(35000)).unwrap();
        let lock = || {
            shared.lock().unwrap().take().unwrap().lock().unwrap();
        };
        lock();
        *shared.lock().unwrap() = Some(open());
        let after = get();
        assert_eq!(after.manual_requests_used, 2051);
        assert_eq!(
            (
                after.manual_input_tokens_used,
                after.manual_output_tokens_used
            ),
            (2051 * 40001, 2051 * 35000)
        );
        assert_eq!(after.manual_usage_unknown_requests, 0);
        for old in ["attempt-0", "attempt-2049", "after-2050"] {
            assert!(can_reserve_manual(&shared, &after, scope(), old, &p).is_err());
        }
        assert!(can_reserve_manual(&shared, &after, scope(), "next", &p).is_ok());
        let id = access(&shared, |_, s| {
            Ok(s.receipt_head.as_ref().unwrap().id.clone())
        })
        .unwrap();
        let path = root.join("VAULT/records").join(format!("{id}.enc.json"));
        let backup = path.with_extension("held");
        std::fs::rename(&path, &backup).unwrap();
        assert!(reserve_manual_linked(&shared, &after, scope(), "next", &p).is_err());
        std::fs::rename(&backup, &path).unwrap();
        let b = reserve_manual_linked(&shared, &after, scope(), "next", &p).unwrap();
        b.mark_manual_uncertain().unwrap();
        assert_eq!(get().manual_uncertain_unacknowledged, 1);
        access(&shared, |v, s| {
            compact(v, s)?;
            assert!(s.manual_entries.values().any(|l| l.uncertain));
            save(v, s)
        })
        .unwrap();
        assert_eq!(get().manual_uncertain_unacknowledged, 1);
        assert!(!get().manual_unpriced_authorized);
    }
}

#[cfg(test)]
mod gateway_writer_coordination_tests {
    use super::*;

    #[test]
    fn reservation_revocation_and_settlement_share_native_transaction_across_vault_handles() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("vault");
        let pass = b"disposable-transaction-fixture";
        Vault::create(&root, pass).unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(pass).unwrap();
            Arc::new(Mutex::new(Some(v)))
        };
        let a = open();
        let b = open();
        let provider = Provider::Openrouter;
        let model = "fixture";
        let get = |port: &Shared| settings(port, Request::View).unwrap();
        provision(&a, &get(&a), provider, Some(model), &mut [b'X'; 32], || Ok(())).unwrap();
        let view = settings(&a, Request::UseInChat {
            mode: Mode::Cloud, provider, model: model.into(), listing_id: "offline".into(),
            acknowledge_uncertain: false, auto_handoff: false, tool_support: None,
        }).unwrap();
        let req = wire::Prepared::direct(provider.target(), model, "fixture", 64).unwrap();
        let scope = || BillingScope { task: "same-authorized-stage", sibling: None };
        let lock = || {
            let guard = a.lock().unwrap();
            crate::active_task::journal08::transaction(guard.as_ref().unwrap()).unwrap()
        };
        let blocked = |err: String| assert!(err.contains("Provider state busy"), "{err}");
        let held = lock();
        assert_eq!(get(&b).revision, view.revision);
        blocked(reserve_manual_linked(&b, &view, scope(), "round-1", &req).err().unwrap());
        blocked(revoke_local_bound(&b, &view, provider, || true).unwrap_err());
        assert_eq!(get(&b).manual_requests_used, 0);
        drop(held);
        let binding = reserve_manual_linked(&b, &view, scope(), "round-1", &req).unwrap();
        let held = lock();
        blocked(binding.record_manual_usage(None, Some(5)).unwrap_err());
        assert!(binding.current());
        drop(held);
        binding.record_manual_usage(None, Some(5)).unwrap();
        let reopened = open();
        assert_eq!(get(&reopened).manual_requests_used, 1);
        assert_eq!(get(&reopened).manual_output_tokens_used, 5);
        assert!(reserve_manual_linked(&reopened, &view, scope(), "round-1", &req).is_err());
        revoke_local_bound(&reopened, &view, provider, || true).unwrap();
        assert!(!get(&a).manual_unpriced_authorized);
    }
}








#[cfg(all(test,feature="smartbridge"))]
mod rc09_switch_tests {
    use super::*;
    use crate::chat_memory::{save_chat_turn_to_vault, recent_ordinary, ChatTurn};
    use crate::continuity::{recent_question,recent_reply};
    const PASS: &[u8] = b"disposable-fixture-switch-test";
    #[test]
    fn private_name_and_topic_survive_switch_and_reopen_without_cross_chat_or_usage() {
        use crate::chat_memory::{saved_question, saved_reply};
        let dir=tempfile::tempdir().unwrap();
        let root=dir.path().join("memory");
        Vault::create(&root,PASS).unwrap();
        let open=||{
            let mut v=Vault::open(&root).unwrap();
            v.unlock(PASS).unwrap();
            Arc::new(Mutex::new(Some(v)))
        };
        let shared=open();
        let thread=uuid::Uuid::new_v4().to_string();
        let other=uuid::Uuid::new_v4().to_string();
        let source={
            let mut guard=shared.lock().unwrap();
            let v=guard.as_mut().unwrap();
            let q="My name is Mira";
            let source=save_chat_turn_to_vault(v,&ChatTurn::new(&thread,q,"OK")).unwrap();
            assert!(crate::owner_identity::capture_turn_identity(v,&source,q,&thread,
                "2026-12-27T18:00:00Z",&||true));
            save_chat_turn_to_vault(v,&ChatTurn::new(&thread,"Atlas is the green kite","Green")).unwrap();
            save_chat_turn_to_vault(v,&ChatTurn::new(&thread,"Unrelated","newer reply")).unwrap();
            save_chat_turn_to_vault(v,&ChatTurn::new(&other,"Atlas is an orange boat","Other")).unwrap();
            source
        };
        let get=||settings(&shared,Request::View).unwrap();
        let recall=|shared:&Shared,q:&str| {
            let guard=shared.lock().unwrap();
            saved_reply(guard.as_ref().unwrap(),&thread,&saved_question(q).unwrap()).unwrap()
        };
        for provider in [Provider::Openrouter,Provider::Sarvam,Provider::OllamaCloud] {
            provision(&shared,&get(),provider,None::<&str>,&mut[b'Y';32],||Ok(())).unwrap();
            for mode in [Mode::Hybrid,Mode::Cloud] {
                let before=settings(&shared,Request::UseInChat{mode,provider,model:"sample/chat".into(),
                    listing_id:"offline".into(),acknowledge_uncertain:false,
                    auto_handoff:mode==Mode::Hybrid,tool_support:Some(false)}).unwrap();
                assert!(recall(&shared,"What's my name?").contains("Mira"));
                let answer=recall(&shared,"What did I tell you about Atlas?");
                assert!(answer.contains("green kite") && !answer.contains("orange") && !answer.contains("newer reply"));
                assert_eq!(get().manual_requests_used,before.manual_requests_used);
            }
        }
        drop(shared);
        let shared=open();
        assert!(recall(&shared,"do you remember my name?").contains("Mira"));
        assert!(recall(&shared,"what did I say about atlas?").contains("green kite"));
        assert!(!recall(&shared,"what did I say about at?").contains("green kite"));
        assert!(saved_question("what did I tell you about Atlas and send it").is_none());
        assert!(saved_question("remember to email me tomorrow").is_none());
        shared.lock().unwrap().as_mut().unwrap().delete_record(&source, "DESKTOP", "fixture").unwrap();
        assert!(!recall(&shared,"what is my name?").contains("Mira"));
    }

    #[test]
    fn vault_reopen_across_profiles_and_reviewed_image_accounting() {
        let dir=tempfile::tempdir().unwrap();
        let root=dir.path().join("vault");
        Vault::create(&root,PASS).unwrap();
        let open=||{
            let mut v=Vault::open(&root).unwrap();
            v.unlock(PASS).unwrap();
            Arc::new(Mutex::new(Some(v)))
        };
        let shared=open();
        let thread=uuid::Uuid::new_v4().to_string();
        let other=uuid::Uuid::new_v4().to_string();
        let get=||settings(&shared,Request::View).unwrap();
        let remember=|id:&str,q:&str,a:&str| {
            save_chat_turn_to_vault(shared.lock().unwrap().as_mut().unwrap(),&ChatTurn::new(id,q,a)).unwrap();
        };
        assert_eq!(get().mode,Mode::Local);
        assert!(!manual_image_scope(&get()));
        remember(&thread,"repeat blue kite","blue kite");
        remember(&other,"other","orange boat");
        for provider in [Provider::Openrouter,Provider::OllamaCloud,Provider::Sarvam] {
            provision(&shared,&get(),provider,None::<&str>,&mut[b'X';32],||Ok(())).unwrap();
        }
        let select=|mode,provider,model:&str,auto_handoff|settings(&shared,Request::UseInChat{
            mode,provider,model:model.into(),listing_id:"offline".into(),acknowledge_uncertain:false,
            auto_handoff,tool_support:Some(false),
        }).unwrap();
        let recall=|sh:&Shared|recent_reply(recent_question("What was the last thing I did?").unwrap(),
            &recent_ordinary(sh.lock().unwrap().as_ref().unwrap(),&thread));
        let hybrid=select(Mode::Hybrid,Provider::Openrouter,"sample/chat",false);
        assert!(!manual_byok_auto_scope(&hybrid));
        assert!(manual_image_scope(&hybrid));
        let model="sample/image";
        let prompt="draw a kite";
        let body=serde_json::to_vec(&wire::image_body(model,prompt,None,None,1).unwrap()).unwrap();
        let reserve=|v:&View,p:&str,live|reserve_reviewed_image(&shared,v,model,&body,p,||live);
        assert!(reserve(&hybrid,prompt,false).is_err());
        assert!(reserve(&hybrid,"different prompt",true).is_err());
        assert!(reserve(&hybrid,"local only",true).is_err());
        assert_eq!(get().manual_requests_used,0);
        let binding=reserve(&hybrid,prompt,true).unwrap();
        assert!(reserve(&hybrid,prompt,true).is_err());
        binding.record_manual_usage(Some(5),Some(8)).unwrap();
        assert_eq!(get().manual_requests_used,1);
        assert_eq!(get().manual_unsettled,0);
        assert!(recall(&shared).contains("blue kite"));
        for (mode,provider,model) in [
            (Mode::Cloud,Provider::Openrouter,"sample/image"),
            (Mode::Hybrid,Provider::OllamaCloud,"fixture"),
            (Mode::Cloud,Provider::Sarvam,"deepseekv4-pro"),
        ]{
            let now=select(mode,provider,model,mode==Mode::Hybrid);
            assert_eq!(manual_image_scope(&now),provider==Provider::Openrouter);
            assert!(reserve(&hybrid,prompt,true).is_err());
            assert!(recall(&shared).contains("blue kite"));
            assert!(!recall(&shared).contains("orange boat"));
        }
        remember(&thread,"repeat green kite","green kite");
        settings(&shared,Request::Configure{mode:Mode::Local,permission:Permission::AskFirst,
            provider:Provider::Openrouter,model:String::new(),authorized:false,limit_micro:0,
            assist_extended:false,assist_workflows:false,additional:vec![]}).unwrap();
        drop(shared);
        let reopened=open();
        assert_eq!(settings(&reopened,Request::View).unwrap().mode,Mode::Local);
        assert!(recall(&reopened).contains("green kite"));
        assert!(!recall(&reopened).contains("orange boat"));
    }
}


// These tests need the full app crate. They never send a provider request.
#[cfg(all(test, feature = "smartbridge"))]
mod selection_vault_regression {
    use super::*;

    fn choose(provider: Provider, model: &str, mode: Mode, ack: bool) -> Request {
        Request::UseInChat {
            mode, provider, model: model.into(), listing_id:"current-list".into(),
            acknowledge_uncertain:ack, auto_handoff:mode==Mode::Hybrid, tool_support:Some(false),
        }
    }

    #[test]
    fn late_a_then_challenge_a_after_selecting_b_and_reopen() {
        let dir=tempfile::tempdir().unwrap();
        let root=dir.path().join("selection-test");
        let password=b"fixture-only-not-a-user-vault";
        Vault::create(&root,password).unwrap();
        let open=|| {
            let mut v=Vault::open(&root).unwrap();
            v.unlock(password).unwrap();
            Arc::new(Mutex::new(Some(v)))
        };
        let shared=open();
        let a=Provider::Openrouter;
        let b=Provider::OllamaCloud;
        for (p,m) in [(a,"fixture-a"),(b,"fixture-b")] {
            provision(&shared,&settings(&shared,Request::View).unwrap(),
                p,m,&mut [b'Z';32],||Ok(())).unwrap();
        }
        let active=settings(&shared,choose(a,"fixture-a",Mode::Cloud,false)).unwrap();
        let request=wire::Prepared::direct(a.target(),"fixture-a","fixture",64).unwrap();
        let old=reserve_manual_linked(&shared,&active,BillingScope {task:"test-a",sibling:None},
            "old-a",&request).unwrap();
        let b_view=settings(&shared,choose(b,"fixture-b",Mode::Hybrid,false)).unwrap();
        old.mark_manual_uncertain().unwrap();
        drop(old);
        let now=settings(&shared,Request::View).unwrap();
        assert_eq!(now.revision,b_view.revision);
        assert!(now.manual_unpriced_authorized && now.auto_handoff);
        assert_eq!((now.manual_uncertain_selected,now.manual_uncertain_unacknowledged),(0,1));
        let scope=setup_snapshot(&now.vault_id,9,now.revision);
        let challenge=settings_checked(&shared,choose(a,"fixture-a",Mode::Cloud,false),
            9,Some(&scope),||Ok(())).err().unwrap();
        let ticket=challenge.strip_prefix("SB_REVIEW_REQUIRED:1:").unwrap();
        assert!(settings_checked_with_ticket(&shared,choose(a,"fixture-a",Mode::Cloud,true),
            9,Some(&scope),Some("wrong"),||Ok(())).is_err());
        assert_eq!(settings(&shared,Request::View).unwrap().revision,now.revision);
        let accepted=settings_checked_with_ticket(&shared,choose(a,"fixture-a",Mode::Cloud,true),
            9,Some(&scope),Some(ticket),||Ok(())).unwrap();
        assert_eq!((accepted.manual_uncertain_selected,accepted.revision),(0,now.revision+1));
        assert!(settings_checked_with_ticket(&shared,choose(a,"fixture-a",Mode::Cloud,true),
            9,Some(&scope),Some(ticket),||Ok(())).is_err());
        drop(shared);
        let reopened=open();
        let again=settings(&reopened,choose(a,"fixture-a",Mode::Hybrid,false)).unwrap();
        assert!(again.manual_unpriced_authorized && again.auto_handoff);
        assert_eq!(again.manual_uncertain_selected,0);
        mutate(&reopened, |v,s| {
            compact(v,s)?;
            save(v,s)?;
            let restored=load(v)?;
            let page=read_page(v,restored.receipt_head.as_ref().unwrap())?;
            assert!(page.rows.values().any(|l|l.uncertain && l.charge_reviewed && l.targets(a,"fixture-a")));
            Ok(())
        }).unwrap();
        assert!(can_reserve_manual(&reopened,&again,BillingScope{task:"test-a",sibling:None},
            "old-a",&request).is_err());
    }
}

#[cfg(test)]
mod selection_review_regression {
    use super::*;

    fn receipt(provider: Provider, model: &str) -> ManualLine {
        ManualLine {
            task:"task".into(), provider, model:model.into(), body:"request-digest".into(),
            revision:3, generation:1, caps: ManualCaps { input_bytes_limit:100,
                input_token_limit:0,output_token_limit:0, request_limit:None, requests_used:0 },
            request_output_limit:0,provider_default:true,settled:true,uncertain:true,
            charge_reviewed:false,not_dispatched:false,typed_entry:None,
            input_tokens:Some(4),output_tokens:None,
        }
    }

    fn choice(provider: Provider, model: &str, mode: Mode, ack: bool) -> Request {
        Request::UseInChat { mode,provider,model:model.into(),listing_id:"current".into(),
            auto_handoff:mode==Mode::Hybrid,tool_support:Some(true),acknowledge_uncertain:ack }
    }

    fn challenge(s:&State,r:&Request) -> String {
        let e=check_target_review(s,r,"snapshot",None).unwrap_err();
        let ticket=e.strip_prefix("SB_REVIEW_REQUIRED:1:").unwrap();
        assert_eq!(ticket.len(),64);
        ticket.into()
    }

    #[test]
    fn all_destinations_are_independent_and_review_is_stable() {
        for p in [Provider::Sarvam, Provider::OllamaCloud, Provider::Openrouter] {
            for mode in [Mode::Hybrid, Mode::Cloud] {
                let q=if p==Provider::Sarvam {Provider::Openrouter} else {Provider::Sarvam};
                let mut s=State::default();
                s.manual_entries.insert("a".into(),receipt(p,"first"));
                s.manual_entries.insert("b".into(),receipt(q,"first"));
                s.manual_entries.insert("c".into(),receipt(p,"other"));
                assert!(check_target_review(&s,&choice(q,"clean",mode,false),"snapshot",None).is_ok());
                let plain=choice(p,"first",mode,false);
                let confirm=choice(p,"first",mode,true);
                let ticket=challenge(&s,&plain);
                check_target_review(&s,&confirm,"snapshot",Some(&ticket)).unwrap();
                activate(&mut s,p,"first",true).unwrap();
                check_target_review(&s,&plain,"snapshot",None).unwrap();
                assert!(s.manual_entries["a"].uncertain && archivable(&s,&s.manual_entries["a"]));
                assert_eq!(s.manual_entries["a"].input_tokens,Some(4));
                assert!(!archivable(&s,&s.manual_entries["b"]));
                assert!(s.manual_entries["c"].needs_review());
                assert!(check_target_review(&s,&confirm,"snapshot",Some(&ticket)).is_err());
                activate(&mut s,p,"first",false).unwrap();
            }
        }
    }

    #[test]
    fn changed_scope_flags_and_same_count_different_attempt_are_rejected() {
        let p=Provider::Openrouter;
        let mut s=State::default();
        s.manual_entries.insert("old".into(),receipt(p,"google/gemini-3-pro-image"));
        let mut r=choice(p,"google/gemini-3-pro-image",Mode::Cloud,true);
        let ticket=challenge(&s,&r);
        assert!(check_target_review(&s,&r,"other",Some(&ticket)).is_err());
        if let Request::UseInChat {ref mut tool_support,..}=r {*tool_support=Some(false);}
        assert!(check_target_review(&s,&r,"snapshot",Some(&ticket)).is_err());
        let r=choice(p,"google/gemini-3-pro-image",Mode::Cloud,true);
        let original=s.manual_entries.remove("old").unwrap();
        s.manual_entries.insert("new".into(),original);
        assert!(check_target_review(&s,&r,"snapshot",Some(&ticket)).is_err());
        assert!(s.manual_entries["new"].needs_review());
    }

    #[test]
    fn unsettled_cannot_be_cleared_by_selection() {
        let mut s=State::default();
        let mut l=receipt(Provider::Sarvam,"one");
        l.settled=false;
        l.uncertain=false;
        s.manual_entries.insert("in-flight".into(),l);
        let r=choice(Provider::Sarvam,"one",Mode::Hybrid,true);
        assert_eq!(check_target_review(&s,&r,"snapshot",Some("fake")).unwrap_err(),"SB_TARGET_PENDING");
        assert!(activate(&mut s,Provider::Sarvam,"one",true).is_err());
        assert!(!s.manual_entries["in-flight"].settled);
    }

    #[test]
    fn legacy_aggregate_never_creates_scoped_consent_and_old_rows_round_trip() {
        let mut s=State::default();
        s.manual_uncertain_acknowledged=1;
        let bytes=serde_json::to_vec(&receipt(Provider::OllamaCloud,"legacy")).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("charge_reviewed"));
        s.manual_entries.insert("legacy".into(),serde_json::from_slice(&bytes).unwrap());
        normalize_reviews(&mut s).unwrap();
        assert_eq!(s.legacy_unscoped_reviews,Some(1));
        assert_eq!(s.manual_uncertain_acknowledged,0);
        assert!(s.manual_entries["legacy"].needs_review());
        activate(&mut s,Provider::OllamaCloud,"legacy",true).unwrap();
        let restored:ManualLine=serde_json::from_slice(&serde_json::to_vec(&s.manual_entries["legacy"]).unwrap()).unwrap();
        assert!(restored.uncertain && restored.charge_reviewed);
        s.manual_entries.get_mut("legacy").unwrap().settled=false;
        assert!(normalize_reviews(&mut s).is_err());
    }

    #[test]
    fn interrupted_legacy_migration_with_both_review_versions_is_rejected() {
        let mut s=State::default();
        s.manual_uncertain_acknowledged=1;
        s.legacy_unscoped_reviews=Some(1);
        assert!(normalize_reviews(&mut s).is_err());
        assert_eq!(s.manual_uncertain_acknowledged,1);
        assert_eq!(s.legacy_unscoped_reviews,Some(1));
    }
}
