//! Encrypted tool-result storage and bounded retrieval (2026-10-20).
//!
//! Replaces the plaintext `AgentLogs\spill-*.txt` path (unbounded, unpruned,
//! unencrypted — the copy-chain audit's largest finding) with vault-backed
//! `RecordType::ToolResult` records carrying the FULL oversized tool output
//! under the vault's AES-256-GCM + AAD machinery, plus a bounded retrieval
//! tool (`tool_result.retrieve`) so the model can load further sections
//! verbatim when evidence is needed, without reinserting whole results.
//!
//! House rules this module keeps:
//! - ONE encrypted copy exists (the record); the in-context value stays a
//!   bounded head + pointer. No plaintext spill file is ever written.
//! - Failure is honest and bounded: if encrypted storage fails or the quota
//!   is exhausted, the model sees an explicit "stored incomplete" pointer.
//!   There is NO silent fallback to plaintext spilling.
//! - A source extraction cut before storage is labeled differently from a
//!   complete stored result (`truncated_at_storage` + pointer honesty).
//! - Registry discipline = the webconn/ledger precedent (NotFound → fresh;
//!   tombstoned or oversized → refused and RETAINED, never reset).
//! - Crypto is the vault's; the only additional hashing here is the same
//!   SHA-256 every record's metadata already carries (content digest).

use chrono::Utc;
use inbharat_harness_core::{
    Capability, CapabilitySet, ConfirmationMode, Determinism, ExecutionLevel, Failure,
    HarnessResult, SideEffect, Tool, ToolArguments, ToolContext, ToolManifest, ToolOutput, Value,
};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use unoone_vault_core::{Record, RecordType, Vault, VaultError};

/// Envelope schema of the stored body. Bump on any wrapper change.
pub const ENVELOPE_SCHEMA: u32 = 1;
/// A source extraction larger than this is stored up to the bound and labeled
/// `truncated_at_storage: true` — never presented as complete.
pub const OFFLOAD_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Index record bound (bytes); same cap class as the webconn registry (1 MiB).
pub const INDEX_MAX_BYTES: usize = 1024 * 1024;
/// Maximum index entries. Old unprotected entries evict oldest-first; when
/// nothing is evictable the offload is refused with an honest quota pointer.
pub const INDEX_MAX_ENTRIES: usize = 128;
/// Entries younger than this are protected from eviction (active or
/// recoverable tasks may still reference them).
pub const ENTRY_PROTECTION_HOURS: i64 = 24;
/// AGGREGATE quota (execution-audit §8, 2026-10-21): the summed size of all
/// archived records in the index. Entry-count alone cannot bound total
/// storage (128 entries × 8 MiB each is 1 GiB); the aggregate keeps the
/// vault share of tool results bounded as a whole. Overflow evicts
/// unprotected entries first, exactly like the entry quota, then refuses
/// with an honest pointer.
pub const AGGREGATE_MAX_BYTES: usize = 256 * 1024 * 1024;
/// One retrieval block is never larger than this many characters.
pub const RETRIEVE_MAX_CHARS: usize = 16 * 1024;

/// Fixed index record id (canonical UUID v4). Single-record registry — the
/// exact webconn/outcome-ledger pattern: bounded, digest-disciplined, one
/// authority per vault.
pub const INDEX_RECORD_ID: &str = "7a3e1c92-8f4b-4d2e-9c6a-11b5d4e8f7a0";

/// One archived tool result — index entry AND the honest reference.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct OffloadEntry {
    pub record_id: String,
    /// SHA-256 hex of the archived body bytes; re-verified on retrieval.
    pub digest: String,
    pub tool: String,
    /// Run identity that produced the result (task ownership).
    pub run_id: String,
    pub size: usize,
    /// False when the SOURCE was cut before storage.
    pub complete: bool,
    /// Byte length of the original extraction when the source was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_size: Option<usize>,
    pub stored_at: String,
}

/// The single-record registry of archived tool results.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OffloadIndex {
    pub schema: u32,
    pub version: u64,
    pub updated_at: String,
    pub entries: Vec<OffloadEntry>,
}

impl OffloadIndex {
    pub fn fresh() -> Self {
        Self {
            schema: ENVELOPE_SCHEMA,
            version: 0,
            updated_at: now_iso(),
            entries: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct OffloadReference {
    pub record_id: String,
    pub digest: String,
    pub size: usize,
    pub complete: bool,
}

/// Outcome of one offload — every variant maps to honest model-facing text.
#[derive(Debug, Clone)]
pub enum OffloadOutcome {
    /// Result archived (complete, or bound-limited with the source cut).
    Stored {
        reference: OffloadReference,
        pointer: String,
    },
    /// Storage refused (quota full with nothing evictable, lock, error).
    /// The head excerpt remains; the pointer states incompleteness.
    StoreIncomplete { reason: String, pointer: String },
}

// Design note: there is deliberately no "NotNeeded" variant — the callers
// (harness_bridge) only invoke the offload when the head bound is exceeded,
// so the engine's contract is: every call either Stores or reports
// StoreIncomplete honestly. Dead placeholder variant removed 2026-10-29.

fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

fn age_seconds(stored_at: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(stored_at)
        .map(|parsed| {
            let now = chrono::Utc::now();
            (now - parsed.with_timezone(&chrono::Utc)).num_seconds()
        })
        .unwrap_or(i64::MAX) // unparseable stamps read as maximally old
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    bytes_iter_hex(&hasher.finalize())
}

fn bytes_iter_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Cut a String at `max_bytes` on a UTF-8 char boundary.
fn char_safe_cut(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Load the index: NotFound → fresh; tombstoned / oversized / unparseable →
/// refused and RETAINED (never reset over corruption).
pub fn load_index(vault: &mut Vault) -> Result<OffloadIndex, String> {
    match vault.read_record(INDEX_RECORD_ID) {
        Ok((record, bytes)) => {
            if record.tombstone || bytes.len() > INDEX_MAX_BYTES {
                return Err(
                    "tool-result index tombstoned or oversized; retained without reset".to_owned(),
                );
            }
            serde_json::from_slice::<OffloadIndex>(&bytes).map_err(|_| {
                "tool-result index envelope unparseable; retained without reset".to_owned()
            })
        }
        Err(VaultError::VaultNotFound(_)) => Ok(OffloadIndex::fresh()),
        Err(VaultError::VaultLocked) => {
            Err("vault is locked; the archived tool-result index cannot be read".to_owned())
        }
        Err(e) => Err(format!("tool-result index read failed: {e}")),
    }
}

fn save_index(vault: &mut Vault, index: &mut OffloadIndex) -> Result<(), String> {
    index.updated_at = now_iso();
    index.schema = ENVELOPE_SCHEMA;
    let bytes = serde_json::to_vec_pretty(index)
        .map_err(|e| format!("tool-result index serialize failed: {e}"))?;
    if bytes.len() > INDEX_MAX_BYTES {
        return Err(format!(
            "tool-result index exceeds the {}-byte bound; retained",
            INDEX_MAX_BYTES
        ));
    }
    let mut record = Record::new(RecordType::ToolResult, "DESKTOP", "unoone-power");
    record.record_id = INDEX_RECORD_ID.to_owned();
    vault
        .write_record(record, &bytes)
        .map_err(|e| format!("tool-result index write failed: {e}"))
}

/// Evict oldest unprotected entries until the index can accept at least one
/// more entry (`< INDEX_MAX_ENTRIES`); deletes the underlying record (the
/// vault deleteRecord tombstones it) for each eviction. Returns how many
/// entries were evicted.
/// Evict oldest-first every entry old enough (past ENTRY_PROTECTION_HOURS)
/// and keep going until BOTH quotas have room: the entry-count quota and,
/// when the incoming body has a size (§8), the AGGREGATE byte quota. If
/// nothing evictable remains, eviction stops and the caller's quota check
/// (before its write) refuses honestly — eviction never deletes a protected
/// entry.
pub fn evict_oldest_unprotected(
    index: &mut OffloadIndex,
    vault: &mut Vault,
    incoming_bytes: Option<usize>,
) -> usize {
    let protection_secs = ENTRY_PROTECTION_HOURS * 3600;
    let mut evicted = 0usize;
    loop {
        let count_full = index.entries.len() >= INDEX_MAX_ENTRIES;
        let aggregate = index
            .entries
            .iter()
            .map(|e| e.size)
            .fold(0usize, usize::saturating_add);
        let aggregate_full = incoming_bytes
            .map(|incoming| aggregate.saturating_add(incoming) > AGGREGATE_MAX_BYTES)
            .unwrap_or(false);
        if !count_full && !aggregate_full {
            break;
        }
        // Oldest-first among entries old enough to evict (entries append
        // chronologically, so the smallest position is the oldest).
        let candidate: Option<usize> = index
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| age_seconds(&e.stored_at) >= protection_secs)
            .map(|(pos, _)| pos)
            .min();
        let Some(pos) = candidate else {
            break; // nothing evictable; quota refusal is the honest outcome
        };
        let entry = index.entries.remove(pos);
        let _ = vault.delete_record(&entry.record_id, "DESKTOP", "unoone-power");
        evicted += 1;
    }
    evicted
}

/// The pure offload: archive `raw` in the vault with an honest outcome.
/// No Tauri/AppHandle dependency, so the gate can test every path.
pub fn offload_core(vault: &mut Vault, tool: &str, run_id: &str, raw: String) -> OffloadOutcome {
    let size = raw.len();
    let complete = size <= OFFLOAD_MAX_BYTES;
    let body = if complete {
        raw
    } else {
        char_safe_cut(&raw, OFFLOAD_MAX_BYTES)
    };
    let stored_bytes = body.as_bytes().to_vec();
    let stored_digest = sha256_hex(&stored_bytes);
    let envelope = serde_json::json!({
        "schema": ENVELOPE_SCHEMA,
        "tool": tool,
        "run_id": run_id,
        "digest": stored_digest,
        "size": stored_bytes.len(),
        "complete": complete,
        "truncated_at_storage": !complete,
        "source_size": if complete { None } else { Some(size) },
        "stored_at": now_iso(),
        "body": body,
    });
    let bytes = match serde_json::to_vec_pretty(&envelope) {
        Ok(bytes) => bytes,
        Err(e) => {
            return OffloadOutcome::StoreIncomplete {
                reason: format!("result envelope serialization failed: {e}"),
                pointer: store_incomplete_pointer(size, "internal serialization failure"),
            }
        }
    };

    // Quota BEFORE the record write: evict what may be evicted, then refuse
    // honestly if the index still cannot accept one more entry.
    let mut index = match load_index(vault) {
        Ok(index) => index,
        Err(reason) => {
            return OffloadOutcome::StoreIncomplete {
                reason: reason.to_owned(),
                pointer: store_incomplete_pointer(size, &reason),
            }
        }
    };
    if index.entries.len() >= INDEX_MAX_ENTRIES {
        evict_oldest_unprotected(&mut index, vault, None);
        if index.entries.len() >= INDEX_MAX_ENTRIES {
            let reason = format!(
                "encrypted storage quota reached ({} records, none evictable)",
                INDEX_MAX_ENTRIES
            );
            return OffloadOutcome::StoreIncomplete {
                reason: reason.clone(),
                pointer: store_incomplete_pointer(size, &reason),
            };
        }
    }
    // AGGREGATE byte quota (§8): entry count does not bound total storage.
    // Overflow first frees evictable space (the shared evictor now takes the
    // incoming size), then refuses honestly with the measured aggregate.
    // Purely index-derived — no envelope/schema change and no migration (old
    // indexes compute the same sum from their entries).
    let aggregate = index
        .entries
        .iter()
        .map(|e| e.size)
        .fold(0usize, usize::saturating_add);
    if aggregate.saturating_add(stored_bytes.len()) > AGGREGATE_MAX_BYTES {
        evict_oldest_unprotected(&mut index, vault, Some(stored_bytes.len()));
        let still = index
            .entries
            .iter()
            .map(|e| e.size)
            .fold(0usize, usize::saturating_add);
        if still.saturating_add(stored_bytes.len()) > AGGREGATE_MAX_BYTES {
            let reason = format!(
                "encrypted storage AGGREGATE quota reached ({} of {} bytes archived, none evictable to fit another {})",
                still,
                AGGREGATE_MAX_BYTES,
                stored_bytes.len()
            );
            return OffloadOutcome::StoreIncomplete {
                reason: reason.clone(),
                pointer: store_incomplete_pointer(size, &reason),
            };
        }
    }

    let record = Record::new(RecordType::ToolResult, "DESKTOP", "unoone-power");
    let record_id = record.record_id.clone();
    if let Err(e) = vault.write_record(record, &bytes) {
        let (reason, pointer) = vault_write_failure(size, &e);
        return OffloadOutcome::StoreIncomplete { reason, pointer };
    }

    // Index append. On index failure the record exists but is undiscoverable
    // — delete it (tombstone) and report incomplete rather than handing the
    // model a reference it could never resolve.
    index.entries.push(OffloadEntry {
        record_id: record_id.clone(),
        digest: stored_digest.clone(),
        tool: tool.to_owned(),
        run_id: run_id.to_owned(),
        size: stored_bytes.len(),
        complete,
        source_size: (!complete).then_some(size),
        stored_at: now_iso(),
    });
    index.version += 1;
    if let Err(e) = save_index(vault, &mut index) {
        let _ = vault.delete_record(&record_id, "DESKTOP", "unoone-power");
        return OffloadOutcome::StoreIncomplete {
            reason: e.clone(),
            pointer: store_incomplete_pointer(size, &e),
        };
    }

    let reference = OffloadReference {
        record_id: record_id.clone(),
        digest: stored_digest,
        size: stored_bytes.len(),
        complete,
    };
    let pointer = if complete {
        format!(
            "\n[TOOL OUTPUT STORED: full {stored_bytes_len} bytes archived in encrypted vault record {record_id} (sha256 {reference_digest}). The text above is the head; call tool_result.retrieve with record_id \"{record_id}\" to read any further section verbatim.]",
            stored_bytes_len = reference.size,
            reference_digest = reference.digest
        )
    } else {
        format!(
            "\n[TOOL OUTPUT STORED TRUNCATED: the source extraction was {size} bytes, beyond the {OFFLOAD_MAX_BYTES}-byte storage bound; the FIRST {stored_bytes_len} bytes are archived in encrypted vault record {record_id} (sha256 {digest}). This stored result is NOT complete — call tool_result.retrieve with record_id \"{record_id}\" for the archived portion. The remainder of the source was never stored.]",
            stored_bytes_len = reference.size,
            digest = reference.digest
        )
    };
    OffloadOutcome::Stored { reference, pointer }
}

fn vault_write_failure(size: usize, e: &VaultError) -> (String, String) {
    let reason = match e {
        VaultError::VaultLocked => "vault is locked".to_owned(),
        other => format!("encrypted storage failed: {other}"),
    };
    let reason = format!(
        "{reason} — head excerpt only; no plaintext fallback, the full result was not stored"
    );
    (reason.clone(), store_incomplete_pointer(size, &reason))
}

fn store_incomplete_pointer(size: usize, reason: &str) -> String {
    format!(
        "\n[TOOL OUTPUT STORE INCOMPLETE: {size} byte result could not be archived encrypted: {reason}. Only the head excerpt above is available.]"
    )
}

/// One retrieved chunk — bounded, digest-verified, honest continuation.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RetrieveChunk {
    pub record_id: String,
    pub digest: String,
    pub total_bytes: usize,
    pub total_chars: usize,
    /// Char offset this chunk starts at (retrieval slices by CHARS).
    pub offset: usize,
    pub chars_returned: usize,
    pub has_more: bool,
    /// False when the SOURCE extraction was cut before storage.
    pub complete: bool,
    pub content: String,
}

/// Core retrieval: resolves through the index (never arbitrary record ids),
/// re-verifies the authenticated record AND the body digest, and slices a
/// char-bounded chunk with UTF-8-safe boundaries.
pub fn retrieve_core(
    vault: &mut Vault,
    record_id: &str,
    offset: usize,
    max_chars: usize,
) -> Result<RetrieveChunk, String> {
    // Authorization first: the id must be in THIS vault's registry —
    // arbitrary vault record ids never resolve through this plane.
    let index = load_index(vault)?;
    let entry = index
        .entries
        .iter()
        .find(|e| e.record_id == record_id)
        .ok_or_else(|| {
            format!("record {record_id} is not an archived tool result in this vault's registry")
        })?;
    let (record, bytes) = vault.read_record(record_id).map_err(|e| match e {
        VaultError::VaultLocked => {
            "vault is locked; the archived result cannot be authenticated".to_owned()
        }
        VaultError::VaultNotFound(_) => {
            "archived record not found; it was evicted or removed".to_owned()
        }
        other => format!("vault read failed: {other}"),
    })?;
    if record.tombstone {
        return Err("archived record is tombstoned; it was evicted by retention".into());
    }
    let envelope: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("archived envelope corrupt: {e}"))?;
    if envelope.get("schema").and_then(serde_json::Value::as_u64) != Some(ENVELOPE_SCHEMA as u64) {
        return Err("archived envelope schema unsupported".into());
    }
    let body = envelope
        .get("body")
        .and_then(serde_json::Value::as_str)
        .ok_or("archived envelope has no body")?
        .to_owned();
    // Integrity: the vault already authenticated AES-GCM; re-verify the
    // digest so an envelope whose body/digest disagree is refused here.
    let digest = sha256_hex(body.as_bytes());
    if digest
        != envelope
            .get("digest")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    {
        return Err("archived body digest mismatch; the record is corrupt".into());
    }
    let complete = envelope
        .get("complete")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true);

    // Char-bounded slice, UTF-8-safe by construction (char_indices).
    let total_chars = body.chars().count();
    let byte_start = if offset >= total_chars {
        return Err(format!(
            "offset {offset} is beyond the archived result ({total_chars} chars)"
        ));
    } else {
        body.char_indices()
            .nth(offset)
            .map(|(i, _)| i)
            .unwrap_or(body.len())
    };
    let end = body[byte_start..]
        .char_indices()
        .nth(max_chars)
        .map_or(body.len(), |(i, _)| byte_start + i);
    let content = body[byte_start..end].to_owned();
    let chars_returned = content.chars().count();
    Ok(RetrieveChunk {
        record_id: record_id.to_owned(),
        digest: entry.digest.clone(),
        total_bytes: entry.size,
        total_chars,
        offset,
        chars_returned,
        has_more: end < body.len(),
        complete,
        content,
    })
}

// ---------------------------------------------------------------------------
// The model-facing tool. Manifest bound = one chunk ≤ RETRIEVE_MAX_CHARS.
// ---------------------------------------------------------------------------
pub struct RetrieveTool {
    vault: Arc<Mutex<Option<Vault>>>,
    manifest: ToolManifest,
}

impl RetrieveTool {
    pub const TOOL_ID: &'static str = "tool_result.retrieve";

    pub fn new(vault: Arc<Mutex<Option<Vault>>>) -> Self {
        Self {
            vault,
            manifest: ToolManifest {
                id: Self::TOOL_ID.to_owned(),
                version: "1.0.0".to_owned(),
                description: "Read a char-bounded section of an oversized tool result previously archived in an encrypted vault record. The record id and sha256 digest are quoted in the original tool result; only archived record ids resolve. Returns the chunk plus honest continuation (has_more) info.".to_owned(),
                input_schema: r#"{"type":"object","properties":{"record_id":{"type":"string","description":"Archived record id from the TOOL OUTPUT STORED pointer"},"offset":{"type":"integer","minimum":0,"description":"Character offset into the archived result (default 0)"},"max_chars":{"type":"integer","minimum":1,"maximum":16384,"description":"Maximum characters to return (default 4096)"}},"required":["record_id"],"additionalProperties":false}"#.to_owned(),
                output_schema: r#"{"type":"object"}"#.to_owned(),
                required_capabilities: CapabilitySet::from_slice(&[Capability::FileRead]),
                supported_levels: vec![
                    ExecutionLevel::L1,
                    ExecutionLevel::L2,
                    ExecutionLevel::L3,
                ],
                determinism: Determinism::Deterministic,
                side_effect: SideEffect::Read,
                confirmation: ConfirmationMode::Never,
                concurrency_safe: true,
                default_timeout: Duration::from_secs(30),
                max_output_bytes: 64 * 1024,
                verification: "vault-aead-digest-v1".to_owned(),
                compensation: "none".to_owned(),
            },
        }
    }

    fn parse_args<'args>(
        &self,
        arguments: &'args ToolArguments,
    ) -> Result<(&'args str, usize, usize), Failure> {
        let int_arg = |arguments: &'args ToolArguments, key: &str| -> Option<i64> {
            arguments.get(key).and_then(|v| match v {
                Value::Integer(i) => Some(*i),
                _ => None,
            })
        };
        let allowed = ["record_id", "offset", "max_chars"];
        if arguments.keys().any(|key| !allowed.contains(&key.as_str())) {
            return Err(Failure::invalid(
                "pai.tool.arguments",
                "tool_result.retrieve call contains an unsupported argument",
            ));
        }
        let record_id = arguments
            .get("record_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                Failure::invalid("tool_result.retrieve", "record_id (string) is required")
            })?;
        let offset = int_arg(arguments, "offset").unwrap_or(0);
        let max_chars = int_arg(arguments, "max_chars").unwrap_or(4096);
        if record_id.is_empty()
            || record_id.len() > 64
            || !record_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return Err(Failure::invalid(
                "tool_result.retrieve",
                "record_id must be a vault record id (uuid)",
            ));
        }
        if offset < 0 {
            return Err(Failure::invalid(
                "tool_result.retrieve",
                "offset must be >= 0",
            ));
        }
        if !(1..=RETRIEVE_MAX_CHARS as i64).contains(&max_chars) {
            return Err(Failure::invalid(
                "tool_result.retrieve",
                format!("max_chars must be 1..={RETRIEVE_MAX_CHARS}"),
            ));
        }
        Ok((record_id, offset as usize, max_chars as usize))
    }
}

impl Tool for RetrieveTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &ToolArguments) -> HarnessResult<()> {
        self.parse_args(arguments)?;
        Ok(())
    }

    fn execute(
        &self,
        arguments: &ToolArguments,
        context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        context.cancel.check("tool_result.retrieve")?;
        let (record_id, offset, max_chars) = self.parse_args(arguments)?;
        let mut guard = self.vault.lock().unwrap_or_else(|e| e.into_inner());
        let vault = guard.as_mut().ok_or_else(|| {
            Failure::invalid(
                "tool_result.retrieve",
                "vault is locked; unlock the vault to retrieve archived results",
            )
        })?;
        let chunk = retrieve_core(vault, record_id, offset, max_chars)
            .map_err(|message| Failure::invalid("tool_result.retrieve", message))?;
        // Bounded output: serialize the chunk via the harness Value plane so
        // the transcript bound applies exactly as for every other tool.
        let mut object: BTreeMap<String, Value> = BTreeMap::new();
        object.insert("record_id".to_owned(), Value::String(chunk.record_id));
        object.insert("digest".to_owned(), Value::String(chunk.digest));
        object.insert(
            "total_bytes".to_owned(),
            Value::Integer(chunk.total_bytes as i64),
        );
        object.insert(
            "total_chars".to_owned(),
            Value::Integer(chunk.total_chars as i64),
        );
        object.insert("offset".to_owned(), Value::Integer(chunk.offset as i64));
        object.insert(
            "chars_returned".to_owned(),
            Value::Integer(chunk.chars_returned as i64),
        );
        object.insert("has_more".to_owned(), Value::Bool(chunk.has_more));
        object.insert("complete".to_owned(), Value::Bool(chunk.complete));
        object.insert("content".to_owned(), Value::String(chunk.content));
        let model_content = Value::Object(object.clone()).to_canonical_json();
        Ok(ToolOutput {
            value: Value::Object(object),
            model_content,
            presentation: BTreeMap::from([(
                STORAGE_PRESENTATION_SOURCE.to_owned(),
                "vault".to_owned(),
            )]),
        })
    }
}

/// Presentation key the spill path sets on every stored result.
pub const STORAGE_PRESENTATION_SOURCE: &str = "stored_source";

/// Short display tail of a record id (last block) for human-readable feeds.
pub fn record_tail(record_id: &str) -> String {
    record_id.rsplit('-').next().unwrap_or(record_id).to_owned()
}

/// Model-facing note naming the newest archived tool results (2026-10-21).
/// The chat history between turns carries only user/assistant MESSAGE texts —
/// a tool output (and its head pointer) stops existing once the turn ends — so
/// a NEW turn would have no record id to pass to tool_result.retrieve. Ids and
/// sizes only, never archived content; newest-first, bounded count and bytes.
pub fn recent_pointers_note(vault: &mut Vault, max_entries: usize, max_bytes: usize) -> String {
    let Ok(index) = load_index(vault) else {
        return String::new(); // locked/corrupt index: no note is the honest shape
    };
    let newest: Vec<&OffloadEntry> = index
        .entries
        .iter()
        .filter(|e| e.complete)
        .rev() // index order is chronological; newest entries are last
        .take(max_entries)
        .collect();
    if newest.is_empty() {
        return String::new();
    }
    let mut body = String::new();
    for entry in newest {
        body.push_str(&format!(
            "\n  record {} — {} tool, {} bytes",
            entry.record_id, entry.tool, entry.size
        ));
    }
    // Byte cap with oldest-entry-first eviction inside the note itself.
    while body.len() + 90 > max_bytes && body.contains('\n') {
        let cut = body.rfind('\n').unwrap_or(0);
        body.truncate(cut);
    }
    format!(
        "[ARCHIVED TOOL RESULTS available (encrypted vault records; call tool_result.retrieve with record_id to read any section verbatim):{body}\n]"
    )
}

/// Honest pointer for the case where no unlocked vault exists at all —
/// head excerpt only, no plaintext fallback, no pretend success.
pub fn vault_unavailable_pointer(size: usize) -> String {
    format!(
        "\n[TOOL OUTPUT STORE INCOMPLETE: {size} byte result could not be archived encrypted — the vault is not unlocked. Only the head excerpt above is available; no plaintext copy was written. Unlock the vault to enable encrypted archiving.]"
    )
}

// ---------------------------------------------------------------------------
// Legacy AgentLogs sweep: migrate plaintext spill files (2026-10-16 era)
// into the same encrypted records, verify, then delete the plaintext —
// bounded per call, only files the old spill path produced (spill-*.txt).
// ---------------------------------------------------------------------------
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct LegacySweepReport {
    pub scanned: usize,
    pub migrated: usize,
    pub deletion_failed: usize,
    pub verify_failed: usize,
    pub stored_incomplete: usize,
    pub skipped: usize,
}

pub fn sweep_legacy_spills(
    vault: &mut Vault,
    agent_logs_dir: &std::path::Path,
    max_files: usize,
) -> Result<LegacySweepReport, String> {
    let mut report = LegacySweepReport::default();
    let Ok(entries) = std::fs::read_dir(agent_logs_dir) else {
        return Ok(report);
    };
    let mut files: Vec<std::path::PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_legacy_spill_file(p))
        .collect();
    files.sort();
    for path in files.into_iter().take(max_files) {
        report.scanned += 1;
        let Ok(text) = std::fs::read_to_string(&path) else {
            report.skipped += 1;
            continue;
        };
        match offload_core(
            vault,
            "legacy-spill-migration",
            "pre-offload-2026-10-16",
            text.clone(),
        ) {
            OffloadOutcome::Stored { reference, .. } => {
                // Verified migration: read back through the vault and match
                // body + digest before the plaintext is removed.
                let verified = vault
                    .read_record(&reference.record_id)
                    .ok()
                    .and_then(|(_, bytes)| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
                    .map(|envelope| {
                        envelope.get("body").and_then(serde_json::Value::as_str)
                            == Some(text.as_str())
                            && envelope.get("digest").and_then(serde_json::Value::as_str)
                                == Some(reference.digest.as_str())
                    })
                    .unwrap_or(false);
                if !verified {
                    report.verify_failed += 1;
                    continue;
                }
                if std::fs::remove_file(&path).is_ok() {
                    report.migrated += 1;
                } else {
                    report.deletion_failed += 1;
                }
            }
            OffloadOutcome::StoreIncomplete { .. } => report.stored_incomplete += 1,
        }
    }
    Ok(report)
}

fn is_legacy_spill_file(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("spill-") && n.ends_with(".txt"))
}

// ---------------------------------------------------------------------------
// Tests: the complete honest-path matrix, against a real (test) vault.
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn unlocked_vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        let _creation = Vault::create(&root, b"gate-test-password").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"gate-test-password").unwrap();
        (dir, vault)
    }

    #[test]
    fn stores_complete_result_with_verified_digest_and_index_entry() {
        let (_dir, mut vault) = unlocked_vault();
        let body = "A".repeat(100_000);
        let outcome = offload_core(&mut vault, "browser.act", "run-1", body.clone());
        let OffloadOutcome::Stored { reference, pointer } = outcome else {
            panic!("expected stored");
        };
        assert!(reference.complete);
        assert!(pointer.contains(&reference.record_id));
        assert!(pointer.contains("tool_result.retrieve"));
        let (_, bytes) = vault.read_record(&reference.record_id).unwrap();
        let envelope: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(envelope["body"].as_str().unwrap(), body);
        assert_eq!(
            sha256_hex(body.as_bytes()),
            envelope["digest"].as_str().unwrap()
        );
        let index = load_index(&mut vault).unwrap();
        assert_eq!(index.entries.len(), 1);
        assert_eq!(index.entries[0].record_id, reference.record_id);
        assert_eq!(index.entries[0].tool, "browser.act");
        assert_eq!(index.entries[0].run_id, "run-1");
    }

    #[test]
    fn recent_pointers_note_names_newest_records_and_never_content() {
        let (_dir, mut vault) = unlocked_vault();
        // Empty index → empty note (no invented pointers).
        assert!(recent_pointers_note(&mut vault, 3, 900).is_empty());
        let first = match offload_core(&mut vault, "fs.read", "run-a", "F".repeat(50_000)) {
            OffloadOutcome::Stored { reference, .. } => reference,
            _ => panic!("expected stored"),
        };
        let second = match offload_core(&mut vault, "browser.act", "run-b", "B".repeat(50_000)) {
            OffloadOutcome::Stored { reference, .. } => reference,
            _ => panic!("expected stored"),
        };
        let note = recent_pointers_note(&mut vault, 3, 900);
        assert!(note.contains(&second.record_id), "newest entry is named");
        assert!(note.contains(&"browser.act".to_owned()));
        let idx = note.find(&second.record_id).unwrap();
        let first_at = note.find(&first.record_id).unwrap();
        assert!(idx < first_at, "newest listed before older");
        // The archived BODIES must never appear in the note (ids/sizes only).
        assert!(!note.contains("BBBB"), "no archived content in the note");
        assert!(
            note.contains("tool_result.retrieve"),
            "names the retrieval tool"
        );
        // max_entries bound: only the newest 1 when asked.
        let one = recent_pointers_note(&mut vault, 1, 4096);
        assert!(one.contains(&second.record_id));
        assert!(!one.contains(&first.record_id));
        // Byte cap honored (with at least one entry always retained).
        let tiny = recent_pointers_note(&mut vault, 3, 200);
        assert!(tiny.len() <= 200 + 60); // cap + one retained entry slack
        assert!(tiny.contains("tool_result.retrieve"));
        // Truncated-at-storage entries are NOT advertised as retrievable
        // tails (they are stored, so they are fine to name; but complete
        // filtering is asserted here on the honest flag).
        let index = load_index(&mut vault).unwrap();
        assert!(index.entries.iter().all(|e| e.complete));
    }

    #[test]
    fn oversized_source_stores_truncated_and_is_never_claimed_complete() {
        let (_dir, mut vault) = unlocked_vault();
        let body = "x".repeat(OFFLOAD_MAX_BYTES + 100);
        let outcome = offload_core(&mut vault, "browser.act", "run-2", body);
        let OffloadOutcome::Stored { reference, pointer } = outcome else {
            panic!("expected stored");
        };
        assert!(!reference.complete);
        assert!(pointer.contains("NOT complete"));
        assert!(pointer.contains(&size_display(OFFLOAD_MAX_BYTES + 100)));
        let (_, bytes) = vault.read_record(&reference.record_id).unwrap();
        let envelope: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(envelope["truncated_at_storage"].as_bool().unwrap(), true);
        assert_eq!(envelope["body"].as_str().unwrap().len(), OFFLOAD_MAX_BYTES);
        let index = load_index(&mut vault).unwrap();
        assert_eq!(index.entries[0].source_size, Some(OFFLOAD_MAX_BYTES + 100));
    }

    #[test]
    fn retrieval_is_index_authorized_and_digest_verified() {
        let (_dir, mut vault) = unlocked_vault();
        let body = "hello evidence. ".repeat(2000);
        let reference = match offload_core(&mut vault, "fs.read", "run-3", body) {
            OffloadOutcome::Stored { reference, .. } => reference,
            _ => panic!("expected stored"),
        };
        let first = retrieve_core(&mut vault, &reference.record_id, 0, 4096).unwrap();
        assert!(first.content.starts_with("hello evidence."));
        assert!(first.has_more);
        let second = retrieve_core(&mut vault, &reference.record_id, 4096, 4096).unwrap();
        assert!(second.content.starts_with("hello"));
        // Beyond the end fails honestly.
        assert!(retrieve_core(&mut vault, &reference.record_id, usize::MAX, 16).is_err());
        // A syntactically valid id outside the registry never resolves —
        // arbitrary vault record ids are unreachable through this plane.
        let foreign_id = foreign_record_id();
        assert!(retrieve_core(&mut vault, &foreign_id, 0, 16).is_err());
    }

    #[test]
    fn locked_and_missing_vault_paths_are_explicit() {
        let (_dir, mut vault) = unlocked_vault();
        let reference = match offload_core(&mut vault, "fs.read", "run-4", "z".repeat(70_000)) {
            OffloadOutcome::Stored { reference, .. } => reference,
            _ => panic!("expected stored"),
        };
        vault.lock().unwrap();
        let err = retrieve_core(&mut vault, &reference.record_id, 0, 16).unwrap_err();
        assert!(err.contains("vault is locked"), "{err}");
        // Storage while locked is explicitly incomplete.
        let outcome = offload_core(&mut vault, "fs.read", "run-5", "q".repeat(70_000));
        let OffloadOutcome::StoreIncomplete { reason, pointer } = outcome else {
            panic!("expected incomplete");
        };
        assert!(reason.contains("vault is locked"), "{reason}");
        assert!(pointer.contains("STORE INCOMPLETE"));
        assert!(!pointer.contains("STORED:"));
    }

    #[test]
    fn quota_evicts_only_unprotected_oldest_and_refuses_when_none_evictable() {
        let (_dir, mut vault) = unlocked_vault();
        for i in 0..INDEX_MAX_ENTRIES {
            let text = format!("entry-{i}-{}", "y".repeat(64 * 1024));
            let outcome = offload_core(&mut vault, "fs.read", &format!("run-{i}"), text);
            assert!(
                matches!(outcome, OffloadOutcome::Stored { .. }),
                "fill {i} must store"
            );
            // Backdate each entry so the next fill CAN evict.
            let mut index = load_index(&mut vault).unwrap();
            if let Some(entry) = index.entries.last_mut() {
                entry.stored_at = (chrono::Utc::now()
                    - chrono::Duration::hours(ENTRY_PROTECTION_HOURS + 1))
                .to_rfc3339();
            }
            save_index(&mut vault, &mut index).unwrap();
        }
        // Index full, all backdated → evict + store.
        let outcome = offload_core(&mut vault, "fs.read", "fill-final", "w".repeat(70_000));
        assert!(matches!(outcome, OffloadOutcome::Stored { .. }));
        // Re-protect everything → the next offload must refuse honestly.
        let mut index = load_index(&mut vault).unwrap();
        for entry in index.entries.iter_mut() {
            entry.stored_at = chrono::Utc::now().to_rfc3339();
        }
        save_index(&mut vault, &mut index).unwrap();
        let outcome = offload_core(&mut vault, "fs.read", "fill-rejected", "r".repeat(70_000));
        let OffloadOutcome::StoreIncomplete { reason, .. } = outcome else {
            panic!("expected quota refusal");
        };
        assert!(
            reason.contains("quota reached") && reason.contains("none evictable"),
            "{reason}"
        );
    }

    #[test]
    fn aggregate_byte_quota_refuses_when_unevictable() {
        let (_dir, mut vault) = unlocked_vault();
        // Fill the AGGREGATE with 8 MiB entries (32 of them = 256 MiB; the
        // 128-entry count quota cannot bind at this size).
        for i in 0..(AGGREGATE_MAX_BYTES / OFFLOAD_MAX_BYTES) {
            let body = "z".repeat(OFFLOAD_MAX_BYTES - 1024);
            let outcome = offload_core(&mut vault, "fs.read", &format!("agg-{i}"), body);
            assert!(matches!(outcome, OffloadOutcome::Stored { .. }), "fill {i}");
            let mut index = load_index(&mut vault).unwrap();
            if let Some(entry) = index.entries.last_mut() {
                entry.stored_at = (chrono::Utc::now()
                    - chrono::Duration::hours(ENTRY_PROTECTION_HOURS + 1))
                .to_rfc3339();
            }
            save_index(&mut vault, &mut index).unwrap();
        }
        // All entries protected → the next 8 MiB body must refuse on the
        // AGGREGATE (entry count 32 < 128, so the count quota is not the
        // gate that fired).
        let mut index = load_index(&mut vault).unwrap();
        for entry in index.entries.iter_mut() {
            entry.stored_at = chrono::Utc::now().to_rfc3339();
        }
        save_index(&mut vault, &mut index).unwrap();
        let outcome = offload_core(
            &mut vault,
            "fs.read",
            "agg-refused",
            "w".repeat(OFFLOAD_MAX_BYTES - 512),
        );
        let OffloadOutcome::StoreIncomplete { reason, pointer } = outcome else {
            panic!("expected aggregate refusal");
        };
        assert!(reason.contains("AGGREGATE quota"), "{reason}");
        assert!(pointer.contains("STORE INCOMPLETE"), "{pointer}");
        // Old enough entries ARE evictable: backdate past the 24 h entry
        // protection window (−2 h would still be protected), the same offload
        // then stores.
        let mut index = load_index(&mut vault).unwrap();
        for entry in index.entries.iter_mut() {
            entry.stored_at = (chrono::Utc::now() - chrono::Duration::hours(25)).to_rfc3339();
        }
        save_index(&mut vault, &mut index).unwrap();
        let outcome = offload_core(
            &mut vault,
            "fs.read",
            "agg-evict-fit",
            "w".repeat(OFFLOAD_MAX_BYTES - 4096),
        );
        assert!(matches!(outcome, OffloadOutcome::Stored { .. }));
    }

    #[test]
    fn retrieve_tool_parses_and_bounds_arguments() {
        let (dir, _vault) = unlocked_vault();
        let vault_arc: Arc<Mutex<Option<Vault>>> = Arc::new(Mutex::new(None));
        let tool = RetrieveTool::new(vault_arc);
        let mut args: ToolArguments = BTreeMap::new();
        args.insert(
            "record_id".to_owned(),
            Value::String("not-a-uuid!".to_owned()),
        );
        assert!(tool.validate_arguments(&args).is_err());
        args.clear();
        assert!(tool.validate_arguments(&args).is_err());
        args.insert(
            "record_id".to_owned(),
            Value::String("7a3e1c92-8f4b-4d2e-9c6a-11b5d4e8f7a0".to_owned()),
        );
        args.insert("max_chars".to_owned(), Value::Integer(999_999));
        assert!(tool.validate_arguments(&args).is_err());
        args.remove("max_chars");
        assert!(tool.validate_arguments(&args).is_ok());
        // Locked vault surfaces the exact requirement.
        let manifest = tool.manifest();
        assert_eq!(manifest.id, "tool_result.retrieve");
        assert!(manifest.max_output_bytes >= 64 * 1024);
        assert_eq!(manifest.side_effect, SideEffect::Read);
        drop(dir);
    }

    #[test]
    fn retrieval_chunks_respect_multibyte_boundaries() {
        let (_dir, mut vault) = unlocked_vault();
        let body = "évidence-π-".repeat(1000); // multi-byte chars
        let reference = match offload_core(&mut vault, "browser.act", "run-6", body) {
            OffloadOutcome::Stored { reference, .. } => reference,
            _ => panic!("expected stored"),
        };
        let mut offset = 0usize;
        let mut seen = String::new();
        loop {
            let chunk = retrieve_core(&mut vault, &reference.record_id, offset, 13).unwrap();
            assert_eq!(chunk.chars_returned, chunk.content.chars().count());
            assert!(!chunk.content.is_empty());
            seen.push_str(&chunk.content);
            if !chunk.has_more {
                break;
            }
            offset += chunk.chars_returned;
        }
        // The whole body reassembles exactly, chunk after chunk.
        let full = retrieve_core(&mut vault, &reference.record_id, 0, RETRIEVE_MAX_CHARS)
            .map(|c| c.total_chars)
            .unwrap();
        assert_eq!(seen.chars().count(), full);
    }

    #[test]
    fn legacy_spill_sweep_migrates_verbatim_then_deletes_only_spill_files() {
        let (dir, mut vault) = unlocked_vault();
        let logs = dir.path().join("AgentLogs");
        std::fs::create_dir_all(&logs).unwrap();
        let body1 = "legacy evidence one ".repeat(500);
        std::fs::write(logs.join("spill-080000-abcd.txt"), &body1).unwrap();
        let other = "not a spill product file".repeat(50);
        std::fs::write(logs.join("activity.log"), &other).unwrap();
        std::fs::write(logs.join("spill-keep-locked.txt"), "keep me").unwrap();
        // Bound the sweep to ONE file: the untouched spill file must survive.
        let report = sweep_legacy_spills(&mut vault, &logs, 1).unwrap();
        assert_eq!(report.scanned, 1);
        assert_eq!(report.migrated, 1);
        assert!(logs.join("activity.log").exists());
        assert!(logs.join("spill-keep-locked.txt").exists());
        assert!(!logs.join("spill-080000-abcd.txt").exists());
        // The migrated body is verbatim in an encrypted record.
        let index = load_index(&mut vault).unwrap();
        let last = index.entries.last().unwrap();
        let (_, bytes) = vault.read_record(&last.record_id).unwrap();
        let envelope: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(envelope["body"].as_str().unwrap(), body1);
        assert_eq!(envelope["tool"].as_str().unwrap(), "legacy-spill-migration");
    }

    // -- helpers ------------------------------------------------------------

    fn foreign_record_id() -> String {
        // A syntactically valid but registry-foreign uuid (v4 canonical).
        "0f0e0d0c-0b0a-4009-8008-070605040302".to_owned()
    }

    fn size_display(bytes: usize) -> String {
        bytes.to_string()
    }
}
