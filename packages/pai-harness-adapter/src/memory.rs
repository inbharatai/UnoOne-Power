use inbharat_harness_core::{
    CancellationToken, ErrorCode, Failure, FailureClass, HarnessResult, MemoryCapabilities,
    MemoryProvider, MemoryQuery, MemoryRecord, MemoryScope,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use unoone_vault_core::{EncryptedRecord, PrivacyLevel, Record, RecordType, Vault, VaultError};

const ENVELOPE_SCHEMA: u32 = 1;
const INDEX_SCHEMA: u32 = 1;
const INDEX_NAMESPACE: &str = "__pai_harness_internal__";
const INDEX_LOGICAL_ID: &str = "memory-index-v1";
const DEFAULT_MAX_REPAIR_RECORDS: usize = 8_192;
const HARD_MAX_REPAIR_RECORDS: usize = 100_000;
const MAX_INDEX_ENTRIES: usize = 100_000;
const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct PaiVaultMemoryProviderConfig {
    pub origin_platform: String,
    pub origin_device_id: String,
    /// Maximum encrypted records inspected when repairing a missing per-scope
    /// memory index. Normal search does not scan the records directory.
    pub max_scan_records: usize,
}

impl Default for PaiVaultMemoryProviderConfig {
    fn default() -> Self {
        Self {
            origin_platform: "POCKET_AI".to_owned(),
            origin_device_id: "unknown-device".to_owned(),
            max_scan_records: DEFAULT_MAX_REPAIR_RECORDS,
        }
    }
}

/// Harness memory backed only by the canonical encrypted Pocket-AI vault.
///
/// There is intentionally no plaintext side database. Stable Harness IDs map
/// to deterministic UUIDv4-shaped vault record IDs, while all user content,
/// attributes and the search index are encrypted by `unoone-vault-core`.
pub struct PaiVaultMemoryProvider {
    vault: Arc<Mutex<Option<Vault>>>,
    config: PaiVaultMemoryProviderConfig,
    /// Semantic memory (2026-10-29): optional embedding rerank against the
    /// resident EmbeddingGemma-2 service (see `with_embedding_rerank`).
    /// It is deterministic and bounded (~1 batched HTTP call). Failure keeps
    /// lexical order; memory search never calls or queues on a chat model.
    embedding_rerank: Option<EmbeddingRerank>,
    semantic_rescue: bool,
    rescue_cache: Mutex<Option<RescueBatch>>,
}

// Per-provider bounded batch, not a second index or persistent store.
// Copy only derived values for the current immutable input set. A canary
// document is re-embedded with each query to detect a replaced service.
struct RescueBatch { identity:[u8;32], since:std::time::Instant, vectors:Vec<Vec<f32>> }
pub(crate) struct EmbeddingRerank {
    model_id: String,
    port: u16,
}

/// Embedding service constants mirrored from the desktop semantic lane
/// (same server, same task-prefix contract — a mismatched prefix
/// measurably drops retrieval quality).
const EMBED_QUERY_PREFIX: &str = "task: search result | query: ";
const EMBED_TEXT_PREFIX: &str = "title: none | text: ";
const EMBED_TEXT_CLIP_CHARS: usize = 600;

impl std::fmt::Debug for PaiVaultMemoryProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PaiVaultMemoryProvider")
            .field("origin_platform", &self.config.origin_platform)
            .field("origin_device_id", &self.config.origin_device_id)
            .field("max_scan_records", &self.config.max_scan_records)
            .field("embedding_rerank", &self.embedding_rerank.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultMemoryEnvelope {
    schema: u32,
    harness_id: String,
    scope: String,
    namespace: String,
    content: String,
    attributes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultMemoryIndexEntry {
    data_record_id: String,
    harness_id: String,
    namespace: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultMemoryIndex {
    schema: u32,
    scope: String,
    entries: BTreeMap<String, VaultMemoryIndexEntry>,
}

impl VaultMemoryIndex {
    fn empty(scope: MemoryScope) -> Self {
        Self {
            schema: INDEX_SCHEMA,
            scope: scope.as_str().to_owned(),
            entries: BTreeMap::new(),
        }
    }
}

impl PaiVaultMemoryProvider {
    pub fn new(
        vault: Arc<Mutex<Option<Vault>>>,
        mut config: PaiVaultMemoryProviderConfig,
    ) -> HarnessResult<Self> {
        if config.origin_platform.trim().is_empty()
            || config.origin_platform.len() > 64
            || config.origin_platform.contains('\0')
            || config.origin_device_id.trim().is_empty()
            || config.origin_device_id.len() > 128
            || config.origin_device_id.contains('\0')
        {
            return Err(Failure::invalid(
                "pai.memory.new",
                "origin platform/device identifiers are invalid",
            ));
        }
        config.max_scan_records = config.max_scan_records.clamp(1, HARD_MAX_REPAIR_RECORDS);
        Ok(Self {
            vault,
            config,
            embedding_rerank: None,
            semantic_rescue: false,
            rescue_cache:Mutex::new(None),
        })
    }

    /// Attach the resident embedding service for cosine rerank of lexical
    /// hits (see `rerank_by_embeddings`). Attach ONLY when the service is
    /// already known healthy — a search must never wait on a model spawn.
    pub fn with_embedding_rerank(mut self, model_id: impl Into<String>, port: u16) -> Self {
        let model_id = model_id.into();
        if port != 0 && !model_id.trim().is_empty() {
            self.embedding_rerank = Some(EmbeddingRerank { model_id, port });
        }
        self
    }

    /// One bounded embedding cosine rerank of lexical hits in place. If the
    /// embedding service is absent or fails, the deterministic lexical order
    /// stands. Never call the chat model from the memory provider.
    fn rerank_lexical_hits(&self, query_text: &str, hits: &mut [MemoryRecord]) {
        if hits.len() < 3 {
            return;
        }
        if let Some(embed) = &self.embedding_rerank {
            self.rerank_by_embeddings(embed, query_text, hits);
        }
    }

    /// Embedding rerank (2026-10-29): one batched /v1/embeddings call with
    /// the query FIRST then each candidate's clipped content, reorder by
    /// cosine descending (lexically-equal ties keep their order). Any
    /// failure — service down, bad shape, dim mismatch — returns false and
    /// the caller keeps lexical order.
    /// Returns true when `hits` was reordered.
    fn rerank_by_embeddings(
        &self,
        embed: &EmbeddingRerank,
        query_text: &str,
        hits: &mut [MemoryRecord],
    ) -> bool {
        let Some(vectors)=Self::embed_batch(embed,query_text,hits) else{return false};
        let (query_vec, candidate_vecs) = match vectors.split_first() {
            Some(split) => split,
            None => return false,
        };
        let order = Self::rerank_order_by_cosine(query_vec, candidate_vecs);
        if order.is_empty() {
            return false;
        }
        let reordered: Vec<MemoryRecord> = order.iter().map(|index| hits[*index].clone()).collect();
        hits.clone_from_slice(&reordered);
        true
    }

    /// Explicit trial only. This broadens local embedding input beyond lexical hits,
    /// never the user's scope or the set exported to any cloud provider.
    pub fn with_semantic_rescue(mut self,enabled:bool)->Self { self.semantic_rescue=enabled; self }

    fn embed_batch(embed:&EmbeddingRerank, query_text:&str,hits:&[MemoryRecord])->Option<Vec<Vec<f32>>>{
        let query_text: String = format!("{}{}", EMBED_QUERY_PREFIX, query_text);
        let mut inputs = vec![Self::clip_embed_text(&query_text, 400)];
        for record in hits.iter() {
            inputs.push(Self::clip_embed_text(
                &format!("{}{}", EMBED_TEXT_PREFIX, record.content),
                EMBED_TEXT_CLIP_CHARS,
            ));
        }
        let body = match serde_json::to_vec(&serde_json::json!({
            "input": inputs,
            "model": embed.model_id,
        })) {
            Ok(bytes) => bytes,
            Err(_) => return None,
        };
        let cancel = CancellationToken::new();
        let response = match crate::llama_local::post_json_localhost(
            embed.port,
            &body,
            std::time::Duration::from_secs(10),
            &cancel,
            "/v1/embeddings",
            None,
        ) {
            Ok(response) => response,
            Err(_) => return None,
        };
        if !(200..300).contains(&(response.status as usize)) {
            return None;
        }
        let payload: serde_json::Value = match serde_json::from_slice(&response.body) {
            Ok(value) => value,
            Err(_) => return None,
        };
        let Some(vectors) = Self::parse_embedding_vectors(&payload, hits.len()) else {
            return None;
        };
        Some(vectors)
    }

    fn rescue(&self,query:&MemoryQuery,ranked:&[(usize,MemoryRecord)])->Option<MemoryRecord>{
        let e=self.embedding_rerank.as_ref()?;
        if !self.semantic_rescue || e.model_id!="embeddinggemma-2" || query.scope!=MemoryScope::Relevant || query.namespace.is_none()
            || query.text.len()>360 || query.text.trim().chars().count()<3 || !(2..=32).contains(&ranked.len())
            || ranked.iter().any(|(_,r)|is_agent_run_trail(r)||r.content.len()>500)
            || ranked.iter().map(|(_,r)|r.content.len()).sum::<usize>()>4800 {return None}
        let mut candidates:Vec<_>=ranked.iter().map(|(_,r)|r.clone()).collect();
        // Lexical sorting changes per query. Cache keys and vector slots must not.
        candidates.sort_by(|a,b| a.id.cmp(&b.id));
        let mut digest=Sha256::new();
        digest.update(e.port.to_le_bytes());
        for r in &candidates {for field in [&r.namespace,&r.id,&r.content] {digest.update(field.len().to_le_bytes());digest.update(field.as_bytes());}}
        let identity:[u8;32]=digest.finalize().into();
        let cached=self.rescue_cache.lock().ok()?.as_ref().filter(|b|b.identity==identity && b.since.elapsed().as_secs()<90).map(|b|b.vectors.clone());
        let batch=Self::embed_batch(e,&query.text,if cached.is_some(){&candidates[..1]}else{&candidates})?;
        let(q,fresh)=batch.split_first()?;
        if q.len()!=768{return None}
        let docs=if let Some(cached)=cached.as_deref(){
            if Self::embed_cosine(&fresh[0],&cached[0])<0.99999{*self.rescue_cache.lock().ok()?=None;return None}
            cached
        }else{
            *self.rescue_cache.lock().ok()?=Some(RescueBatch{identity,since:std::time::Instant::now(),vectors:fresh.to_vec()});fresh
        };
        let order=Self::rerank_order_by_cosine(q,docs);
        let top=Self::embed_cosine(q,&docs[order[0]]);
        let margin=top-Self::embed_cosine(q,&docs[order[1]]);
        // Scores are model-specific. These are development thresholds, not
        // probabilities. A second close answer or weak association abstains.
        if top<0.79 || margin<0.02 {return None}
        Some(candidates[order[0]].clone())
    }

    /// Char-boundary-safe clip for embed inputs (server inputs are arbitrary
    /// local text — a byte-index slice would panic on multibyte content).
    fn clip_embed_text(text: &str, max_chars: usize) -> String {
        text.chars().take(max_chars).collect()
    }

    /// Strict /v1/embeddings parse: exactly one query vector plus one vector
    /// per candidate, non-empty, all decodeable, all one length. Any deviation
    /// is None (fail-open), never a partial ranking.
    fn parse_embedding_vectors(
        payload: &serde_json::Value,
        expected_candidates: usize,
    ) -> Option<Vec<Vec<f32>>> {
        let data = payload.get("data")?.as_array()?;
        if data.len() != expected_candidates + 1 {
            return None;
        }
        let mut lengths: Option<usize> = None;
        let mut out = Vec::with_capacity(data.len());
        let has_index=data.iter().any(|item|item.get("index").is_some());
        let mut rows=data.iter().collect::<Vec<_>>();
        if has_index {rows.sort_by_key(|item|item.get("index").and_then(|i|i.as_u64()));}
        for (idx,item) in rows.into_iter().enumerate() {
            if has_index && item.get("index")?.as_u64()? != idx as u64 {return None}
            let array = item.get("embedding")?.as_array()?;
            if array.is_empty() {
                return None;
            }
            let length = array.len();
            if let Some(existing) = lengths {
                if existing != length {
                    return None; // dimension mismatch — spaces cannot be mixed
                }
            }
            lengths = Some(length);
            out.push(
                array
                    .iter()
                    .map(|value| value.as_f64().map(|f| f as f32))
                    .collect::<Option<Vec<f32>>>()?,
            );
        }
        if out.iter().any(|v| v.iter().any(|x|!x.is_finite()) || v.iter().all(|x|*x==0.0)){return None}
        Some(out)
    }

    /// Cosine similarity, f64 accumulation, degenerate → 0.0 (same contract
    /// as the desktop semantic lane).
    fn embed_cosine(a: &[f32], b: &[f32]) -> f32 {
        if a.len() != b.len() {
            return 0.0;
        }
        let mut dot = 0f64;
        let mut norm_a = 0f64;
        let mut norm_b = 0f64;
        for (&x, &y) in a.iter().zip(b.iter()) {
            let xf = x as f64;
            let yf = y as f64;
            dot += xf * yf;
            norm_a += xf * xf;
            norm_b += yf * yf;
        }
        let product = norm_a.sqrt() * norm_b.sqrt();
        if product == 0.0 {
            return 0.0;
        }
        ((dot / product) as f32).clamp(-1.0, 1.0)
    }

    /// Stable order by cosine descending: ties preserve the caller's lexical
    /// order, so a degenerate tie degrades to the lexical order rather than
    /// an arbitrary one. Empty result = non-finite scores (input shapes
    /// unrecoverable); the caller treats it as "rerank failed".
    fn rerank_order_by_cosine(query: &[f32], candidates: &[Vec<f32>]) -> Vec<usize> {
        if candidates.is_empty() || query.is_empty() {
            return Vec::new();
        }
        let mut scored: Vec<(usize, f32)> = candidates
            .iter()
            .enumerate()
            .map(|(index, candidate)| (index, Self::embed_cosine(query, candidate)))
            .collect();
        if scored.iter().any(|(_, score)| !score.is_finite()) {
            return Vec::new();
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.into_iter().map(|(index, _)| index).collect()
    }

    fn with_vault<R>(
        &self,
        operation: &'static str,
        f: impl FnOnce(&Vault) -> HarnessResult<R>,
    ) -> HarnessResult<R> {
        let guard = self.vault.lock().map_err(|_| {
            Failure::new(
                ErrorCode::ProviderFailed,
                FailureClass::Persistence,
                operation,
                "Pocket AI vault mutex was poisoned",
            )
        })?;
        let vault = guard.as_ref().ok_or_else(|| {
            Failure::new(
                ErrorCode::PermissionDenied,
                FailureClass::Persistence,
                operation,
                "Pocket AI vault is locked",
            )
        })?;
        if !vault.is_unlocked() {
            return Err(Failure::new(
                ErrorCode::PermissionDenied,
                FailureClass::Persistence,
                operation,
                "Pocket AI vault is locked",
            ));
        }
        f(vault)
    }

    fn with_vault_mut<R>(
        &self,
        operation: &'static str,
        f: impl FnOnce(&mut Vault) -> HarnessResult<R>,
    ) -> HarnessResult<R> {
        let mut guard = self.vault.lock().map_err(|_| {
            Failure::new(
                ErrorCode::ProviderFailed,
                FailureClass::Persistence,
                operation,
                "Pocket AI vault mutex was poisoned",
            )
        })?;
        let vault = guard.as_mut().ok_or_else(|| {
            Failure::new(
                ErrorCode::PermissionDenied,
                FailureClass::Persistence,
                operation,
                "Pocket AI vault is locked",
            )
        })?;
        if !vault.is_unlocked() {
            return Err(Failure::new(
                ErrorCode::PermissionDenied,
                FailureClass::Persistence,
                operation,
                "Pocket AI vault is locked",
            ));
        }
        f(vault)
    }

    fn record_id(scope: MemoryScope, namespace: &str, id: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"pai-harness-memory-v1\0");
        hasher.update(scope.as_str().as_bytes());
        hasher.update(b"\0");
        hasher.update(namespace.as_bytes());
        hasher.update(b"\0");
        hasher.update(id.as_bytes());
        let digest = hasher.finalize();
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        // Vault record IDs are required to be canonical lowercase UUIDv4s. The
        // deterministic digest is reshaped to the UUID v4/variant bit pattern;
        // this is a storage key, not a claim of random UUID generation.
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
        )
    }

    fn logical_key(scope: MemoryScope, namespace: &str, id: &str) -> String {
        format!("{}\u{1f}{namespace}\u{1f}{id}", scope.as_str())
    }

    fn index_record_id(scope: MemoryScope) -> String {
        Self::record_id(scope, INDEX_NAMESPACE, INDEX_LOGICAL_ID)
    }

    fn record_type(scope: MemoryScope) -> RecordType {
        match scope {
            MemoryScope::Conversation => RecordType::Message,
            MemoryScope::Preferences => RecordType::Preference,
            MemoryScope::Project => RecordType::ContextSnapshot,
            MemoryScope::Document => RecordType::Document,
            MemoryScope::Relevant | MemoryScope::Extended => RecordType::Memory,
            MemoryScope::None => RecordType::Memory,
        }
    }

    fn encode(record: &MemoryRecord) -> HarnessResult<Vec<u8>> {
        let envelope = VaultMemoryEnvelope {
            schema: ENVELOPE_SCHEMA,
            harness_id: record.id.clone(),
            scope: record.scope.as_str().to_owned(),
            namespace: record.namespace.clone(),
            content: record.content.clone(),
            attributes: record.attributes.clone(),
        };
        serde_json::to_vec(&envelope).map_err(|error| {
            Failure::new(
                ErrorCode::Internal,
                FailureClass::Internal,
                "pai.memory.encode",
                format!("failed to encode memory envelope: {error}"),
            )
        })
    }

    fn decode(bytes: &[u8]) -> HarnessResult<MemoryRecord> {
        let envelope: VaultMemoryEnvelope = serde_json::from_slice(bytes).map_err(|_| {
            Failure::new(
                ErrorCode::ProviderFailed,
                FailureClass::Persistence,
                "pai.memory.decode",
                "encrypted vault record is not a supported Harness memory envelope",
            )
        })?;
        if envelope.schema != ENVELOPE_SCHEMA {
            return Err(Failure::new(
                ErrorCode::CapabilityUnavailable,
                FailureClass::Persistence,
                "pai.memory.decode",
                "unsupported Harness memory envelope schema",
            ));
        }
        let scope = parse_scope(&envelope.scope)?;
        let record = MemoryRecord {
            id: envelope.harness_id,
            scope,
            namespace: envelope.namespace,
            content: envelope.content,
            attributes: envelope.attributes,
        };
        record.validate()?;
        Ok(record)
    }

    fn read_index(
        &self,
        vault: &Vault,
        scope: MemoryScope,
    ) -> HarnessResult<(VaultMemoryIndex, bool)> {
        let id = Self::index_record_id(scope);
        match vault.read_record(&id) {
            Ok((_metadata, bytes)) => {
                if bytes.len() > MAX_INDEX_BYTES {
                    return Err(Failure::new(
                        ErrorCode::ProviderFailed,
                        FailureClass::Persistence,
                        "pai.memory.index.read",
                        "encrypted memory index exceeds hard size limit",
                    ));
                }
                let index: VaultMemoryIndex = serde_json::from_slice(&bytes).map_err(|_| {
                    Failure::new(
                        ErrorCode::ProviderFailed,
                        FailureClass::Persistence,
                        "pai.memory.index.read",
                        "encrypted memory index is malformed",
                    )
                })?;
                if index.schema != INDEX_SCHEMA
                    || index.scope != scope.as_str()
                    || index.entries.len() > MAX_INDEX_ENTRIES
                {
                    return Err(Failure::new(
                        ErrorCode::ProviderFailed,
                        FailureClass::Persistence,
                        "pai.memory.index.read",
                        "encrypted memory index schema, scope, or size is invalid",
                    ));
                }
                Ok((index, true))
            }
            Err(VaultError::VaultNotFound(_)) | Err(VaultError::NotPermitted(_)) => {
                Ok((VaultMemoryIndex::empty(scope), false))
            }
            Err(error) => Err(map_vault_error("pai.memory.index.read", error)),
        }
    }

    fn write_index(
        &self,
        vault: &mut Vault,
        scope: MemoryScope,
        index: &VaultMemoryIndex,
    ) -> HarnessResult<()> {
        if index.schema != INDEX_SCHEMA
            || index.scope != scope.as_str()
            || index.entries.len() > MAX_INDEX_ENTRIES
        {
            return Err(Failure::new(
                ErrorCode::BudgetExceeded,
                FailureClass::Persistence,
                "pai.memory.index.write",
                "memory index exceeds supported bounds",
            ));
        }
        let bytes = serde_json::to_vec(index).map_err(|error| {
            Failure::new(
                ErrorCode::Internal,
                FailureClass::Internal,
                "pai.memory.index.write",
                format!("failed to serialize encrypted memory index: {error}"),
            )
        })?;
        if bytes.len() > MAX_INDEX_BYTES {
            return Err(Failure::new(
                ErrorCode::BudgetExceeded,
                FailureClass::Persistence,
                "pai.memory.index.write",
                "memory index exceeds encrypted size limit",
            ));
        }

        let record_id = Self::index_record_id(scope);
        let mut metadata = match vault.read_record(&record_id) {
            Ok((metadata, _)) => metadata,
            Err(VaultError::VaultNotFound(_)) | Err(VaultError::NotPermitted(_)) => {
                let mut fresh = Record::new(
                    RecordType::ContextSnapshot,
                    &self.config.origin_platform,
                    &self.config.origin_device_id,
                );
                fresh.record_id = record_id;
                fresh
            }
            Err(error) => return Err(map_vault_error("pai.memory.index.write", error)),
        };
        metadata.record_type = RecordType::ContextSnapshot;
        metadata.privacy_level = PrivacyLevel::Private;
        metadata.origin_platform = self.config.origin_platform.clone();
        metadata.origin_device_id = self.config.origin_device_id.clone();
        vault
            .write_record(metadata, &bytes)
            .map_err(|error| map_vault_error("pai.memory.index.write", error))
    }

    fn read_logical(
        &self,
        scope: MemoryScope,
        namespace: &str,
        id: &str,
    ) -> HarnessResult<Option<(Record, MemoryRecord)>> {
        let record_id = Self::record_id(scope, namespace, id);
        self.with_vault("pai.memory.retrieve", |vault| {
            match vault.read_record(&record_id) {
                Ok((metadata, bytes)) => Ok(Some((metadata, Self::decode(&bytes)?))),
                Err(VaultError::VaultNotFound(_)) | Err(VaultError::NotPermitted(_)) => Ok(None),
                Err(error) => Err(map_vault_error("pai.memory.retrieve", error)),
            }
        })
    }

    fn write_logical(&self, record: MemoryRecord, update_only: bool) -> HarnessResult<()> {
        record.validate()?;
        let payload = Self::encode(&record)?;
        let record_id = Self::record_id(record.scope, &record.namespace, &record.id);
        self.with_vault_mut("pai.memory.store", |vault| {
            let existing = match vault.read_record(&record_id) {
                Ok((metadata, _)) => Some(metadata),
                Err(VaultError::VaultNotFound(_)) | Err(VaultError::NotPermitted(_)) => None,
                Err(error) => return Err(map_vault_error("pai.memory.store", error)),
            };
            if update_only && existing.is_none() {
                return Err(Failure::new(
                    ErrorCode::NotFound,
                    FailureClass::Persistence,
                    "pai.memory.update",
                    "memory record does not exist",
                ));
            }
            if !update_only && existing.is_some() {
                return Err(Failure::new(
                    ErrorCode::Conflict,
                    FailureClass::User,
                    "pai.memory.store",
                    "memory record already exists; use update for replacement",
                ));
            }

            // Index first while the vault mutex is held. If power is lost before
            // the data write, the stale index entry is self-healed on search.
            // This ordering makes a retry of store safe: no data record exists,
            // so the retry is not falsely rejected as a duplicate.
            let (mut index, _exists) = self.read_index(vault, record.scope)?;
            let key = Self::logical_key(record.scope, &record.namespace, &record.id);
            index.entries.insert(
                key,
                VaultMemoryIndexEntry {
                    data_record_id: record_id.clone(),
                    harness_id: record.id.clone(),
                    namespace: record.namespace.clone(),
                },
            );
            self.write_index(vault, record.scope, &index)?;

            let mut metadata = existing.unwrap_or_else(|| {
                let mut fresh = Record::new(
                    Self::record_type(record.scope),
                    &self.config.origin_platform,
                    &self.config.origin_device_id,
                );
                fresh.record_id = record_id.clone();
                fresh
            });
            metadata.record_type = Self::record_type(record.scope);
            metadata.privacy_level = PrivacyLevel::Private;
            metadata.origin_platform = self.config.origin_platform.clone();
            metadata.origin_device_id = self.config.origin_device_id.clone();

            vault
                .write_record(metadata, &payload)
                .map_err(|error| map_vault_error("pai.memory.store", error))
        })
    }

    fn rebuild_index(
        &self,
        vault: &mut Vault,
        scope: MemoryScope,
    ) -> HarnessResult<VaultMemoryIndex> {
        let root: PathBuf = vault.vault_root().join("VAULT").join("records");
        let mut paths = fs::read_dir(&root)
            .map_err(|error| {
                Failure::new(
                    ErrorCode::ProviderFailed,
                    FailureClass::Persistence,
                    "pai.memory.index.repair",
                    format!("cannot read encrypted vault record directory: {error}"),
                )
            })?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|x| x.to_str())
                    .is_some_and(|name| name.ends_with(".enc.json"))
            })
            .collect::<Vec<_>>();
        paths.sort();
        if paths.len() > self.config.max_scan_records {
            return Err(Failure::new(
                ErrorCode::BudgetExceeded,
                FailureClass::Persistence,
                "pai.memory.index.repair",
                format!(
                    "memory index repair requires scanning {} records, above configured limit {}",
                    paths.len(),
                    self.config.max_scan_records
                ),
            ));
        }

        let mut index = VaultMemoryIndex::empty(scope);
        let index_record_id = Self::index_record_id(scope);
        for path in paths {
            let Some(name) = path.file_name().and_then(|x| x.to_str()) else {
                continue;
            };
            let Some(record_id) = name.strip_suffix(".enc.json") else {
                continue;
            };
            if record_id == index_record_id {
                continue;
            }

            // Read plaintext metadata first so unrelated vault domains do not
            // incur a decrypt attempt. Metadata is authenticated by vault-core
            // when the actual record is read below.
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(envelope) = serde_json::from_str::<EncryptedRecord>(&raw) else {
                continue;
            };
            if envelope.metadata.tombstone
                || envelope.metadata.record_type != Self::record_type(scope)
            {
                continue;
            }
            let Ok((_metadata, bytes)) = vault.read_record(record_id) else {
                continue;
            };
            let Ok(memory) = Self::decode(&bytes) else {
                continue;
            };
            if memory.scope != scope {
                continue;
            }
            if index.entries.len() >= MAX_INDEX_ENTRIES {
                return Err(Failure::new(
                    ErrorCode::BudgetExceeded,
                    FailureClass::Persistence,
                    "pai.memory.index.repair",
                    "memory index entry limit exceeded",
                ));
            }
            index.entries.insert(
                Self::logical_key(memory.scope, &memory.namespace, &memory.id),
                VaultMemoryIndexEntry {
                    data_record_id: record_id.to_owned(),
                    harness_id: memory.id,
                    namespace: memory.namespace,
                },
            );
        }
        self.write_index(vault, scope, &index)?;
        Ok(index)
    }

    fn indexed_candidates(&self, query: &MemoryQuery) -> HarnessResult<Vec<MemoryRecord>> {
        query.validate()?;
        self.with_vault_mut("pai.memory.search", |vault| {
            let (mut index, exists) = self.read_index(vault, query.scope)?;
            if !exists {
                index = self.rebuild_index(vault, query.scope)?;
            }

            let mut stale = Vec::new();
            let mut out = Vec::new();
            for (key, entry) in &index.entries {
                if query
                    .namespace
                    .as_ref()
                    .is_some_and(|namespace| namespace != &entry.namespace)
                {
                    continue;
                }
                match vault.read_record(&entry.data_record_id) {
                    Ok((_metadata, bytes)) => {
                        let Ok(memory) = Self::decode(&bytes) else {
                            stale.push(key.clone());
                            continue;
                        };
                        if memory.scope != query.scope
                            || memory.id != entry.harness_id
                            || memory.namespace != entry.namespace
                        {
                            stale.push(key.clone());
                            continue;
                        }
                        out.push(memory);
                    }
                    Err(VaultError::VaultNotFound(_)) | Err(VaultError::NotPermitted(_)) => {
                        stale.push(key.clone());
                    }
                    Err(error) => return Err(map_vault_error("pai.memory.search", error)),
                }
            }

            if !stale.is_empty() {
                for key in stale {
                    index.entries.remove(&key);
                }
                self.write_index(vault, query.scope, &index)?;
            }
            Ok(out)
        })
    }
}

impl MemoryProvider for PaiVaultMemoryProvider {
    fn capabilities(&self) -> MemoryCapabilities {
        MemoryCapabilities {
            scopes: vec![
                MemoryScope::Conversation,
                MemoryScope::Preferences,
                MemoryScope::Relevant,
                MemoryScope::Project,
                MemoryScope::Document,
                MemoryScope::Extended,
            ],
            can_retrieve: true,
            can_search: true,
            can_store: true,
            can_update: true,
            can_delete: true,
            max_results: 64,
        }
    }

    fn retrieve(
        &self,
        scope: MemoryScope,
        namespace: &str,
        id: &str,
    ) -> HarnessResult<Option<MemoryRecord>> {
        if scope == MemoryScope::None
            || namespace.is_empty()
            || namespace.len() > 256
            || namespace.contains('\0')
            || !valid_memory_id(id)
        {
            return Err(Failure::invalid(
                "pai.memory.retrieve",
                "invalid scope, namespace, or id",
            ));
        }
        self.read_logical(scope, namespace, id)
            .map(|item| item.map(|(_, memory)| memory))
    }

    fn search(&self, query: &MemoryQuery) -> HarnessResult<Vec<MemoryRecord>> {
        // Failed/stopped run trails are durable diagnostic history, not
        // procedures to replay. Keep them available through explicit vault
        // search/retrieve, but exclude them from implicit context supplied to
        // every model before it acts.
        let candidates = self
            .indexed_candidates(query)?
            .into_iter()
            .filter(|record| !is_unfinished_run_trail(record))
            .collect::<Vec<_>>();
        let terms = lexical_terms(&query.text);
        // Only an explicit empty lookup may request recent history. A short
        // nonempty query with no usable lexical terms is not a wildcard.
        if terms.is_empty() && !query.text.is_empty() {
            return Ok(Vec::new());
        }
        // Index only the (bounded) query stems, never vault content.
        let stems: BTreeMap<_, _> = terms
            .iter()
            .filter_map(|term| english_stem(term).map(|root| (root, term.as_str())))
            .collect();
        let mut ranked = candidates
            .into_iter()
            .map(|record| {
                let mut searchable = record.id.to_lowercase();
                searchable.push(' ');
                searchable.push_str(&record.content.to_lowercase());
                for (key, value) in &record.attributes {
                    searchable.push(' ');
                    searchable.push_str(&key.to_lowercase());
                    searchable.push(' ');
                    searchable.push_str(&value.to_lowercase());
                }
                let score = if terms.is_empty() {
                    0usize
                } else {
                    lexical_score(&terms, &stems, &searchable)
                };
                (score, record)
            })
            .collect::<Vec<_>>();
        if terms.is_empty() {
            // Empty-text search is the universal Harness contract for an exact
            // recent conversation window. Select newest first, then return the
            // bounded window in chronological order for model readability.
            ranked.sort_by_key(|(_, record)| Reverse(conversation_order_key(record)));
            let mut recent = ranked
                .into_iter()
                .map(|(_, record)| record)
                .take(query.limit.min(256))
                .collect::<Vec<_>>();
            recent.sort_by_key(conversation_order_key);
            Ok(recent)
        } else {
            ranked.sort_by_key(|(score, record)| (Reverse(*score), record.id.clone()));
            // A full short match supersedes partial distractors. Otherwise
            // require corroboration on longer queries, allowing multi-source
            // requests whose terms are split across several records.
            let best = ranked.first().map_or(0, |(score, _)| *score);
            // A unique matching subject at the start of both strings is a
            // stronger anchor than an isolated mention anywhere in the body.
            let unique_subject = best == 1
                && ranked.get(1).is_none_or(|(score, _)| *score == 0)
                && lexical_words(&query.text).next().is_some_and(|first| {
                    let first = first.to_lowercase();
                    terms.contains(&first)
                        && lexical_words(&ranked[0].1.content)
                            .next()
                            .is_some_and(|word| word.to_lowercase() == first)
                });
            // A project is already scoped by its authorized namespace. A short
            // project fact need not repeat workflow verbs from a resume request.
            let minimum = if unique_subject || query.scope == MemoryScope::Project {
                1
            } else if terms.len() <= 3 && best == terms.len() {
                best
            } else if terms.len() >= 3 {
                2
            } else {
                1
            };
            // Reranking alone cannot recover a candidate with no lexical
            // overlap. Probe only weak shortfalls, not strong exact evidence.
            let rescued=if best < terms.len() && best<=1 {self.rescue(query,&ranked)}else{None};
            let mut hits: Vec<MemoryRecord> = ranked
                .into_iter()
                .take_while(|(score, _)| *score >= minimum)
                .map(|(_, record)| record)
                .take(query.limit.min(64))
                .collect();
            // Gap 5: after the lexical filter, one bounded model call
            // reorders the hits by real relevance. Fail-open — the lexical
            // order above is returned untouched on any rerank failure.
            if let Some(winner)=rescued {
                hits.retain(|r|r.id!=winner.id);
                hits.insert(0,winner); hits.truncate(query.limit.min(64));
            }else{self.rerank_lexical_hits(&query.text, &mut hits);}
            // No Vault guard across the HTTP call. Re-read eligible rows now:
            // deletion, revision or a namespace switch during inference must win.
            if self.embedding_rerank.is_some()&&!hits.is_empty(){
                let fresh=self.indexed_candidates(query)?;
                hits.retain(|r|fresh.iter().any(|now|now==r));
            }
            // Do not replay an entire old conversation/tool result in the
            // memory rider. A compact projection carries only task subject
            // terms and the tool-call sequence. Arguments, screen text, URLs,
            // coordinates, window titles, and model identity are omitted;
            // the current run must rediscover and verify live state.
            for record in &mut hits {
                if is_agent_run_trail(record) {
                    record.content = compact_workflow_hint(&record.content);
                }
            }
            Ok(hits)
        }
    }

    fn store(&self, record: MemoryRecord) -> HarnessResult<()> {
        self.write_logical(record, false)
    }

    fn update(&self, record: MemoryRecord) -> HarnessResult<()> {
        self.write_logical(record, true)
    }

    fn delete(&self, scope: MemoryScope, namespace: &str, id: &str) -> HarnessResult<bool> {
        if self.retrieve(scope, namespace, id)?.is_none() {
            return Ok(false);
        }
        let record_id = Self::record_id(scope, namespace, id);
        self.with_vault_mut("pai.memory.delete", |vault| {
            vault
                .delete_record(
                    &record_id,
                    &self.config.origin_platform,
                    &self.config.origin_device_id,
                )
                .map_err(|error| map_vault_error("pai.memory.delete", error))?;

            // Tombstone first. If power is lost before the index update, search
            // sees the stale entry and removes it automatically on next use.
            let (mut index, exists) = self.read_index(vault, scope)?;
            if exists {
                index
                    .entries
                    .remove(&Self::logical_key(scope, namespace, id));
                self.write_index(vault, scope, &index)?;
            }
            Ok(())
        })?;
        Ok(true)
    }
}

fn conversation_order_key(record: &MemoryRecord) -> (u128, u32, String) {
    let timestamp = record
        .attributes
        .get("created_at_ms")
        .and_then(|value| value.parse::<u128>().ok())
        .unwrap_or(0);
    let role_order = record
        .attributes
        .get("role_order")
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(0);
    (timestamp, role_order, record.id.clone())
}

fn valid_memory_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
}

fn parse_scope(scope: &str) -> HarnessResult<MemoryScope> {
    match scope {
        "conversation" => Ok(MemoryScope::Conversation),
        "preferences" => Ok(MemoryScope::Preferences),
        "relevant" => Ok(MemoryScope::Relevant),
        "project" => Ok(MemoryScope::Project),
        "document" => Ok(MemoryScope::Document),
        "extended" => Ok(MemoryScope::Extended),
        _ => Err(Failure::new(
            ErrorCode::CapabilityUnavailable,
            FailureClass::Persistence,
            "pai.memory.scope",
            "unsupported memory scope in vault record",
        )),
    }
}

// Separate from the workflow-hint tokenizer: changing retrieval should not
// change the compact projection of a previously completed run.
fn lexical_words(text: &str) -> impl Iterator<Item = &str> {
    // Keep combining marks with their base (notably Indic vowel signs and
    // viramas). This is a bounded set of ranges, not full UAX #29 segmentation.
    text.split(|c: char| {
        !c.is_alphanumeric()
            && !matches!(c as u32, 0x300..=0x36f | 0x64b..=0x65f | 0x900..=0x963
                | 0x981..=0x9e3 | 0xa01..=0xa63 | 0xa81..=0xae3 | 0xb01..=0xb63
                | 0xb82..=0xbcd | 0xc00..=0xc63 | 0xc80..=0xce3 | 0xd00..=0xd63)
    })
    .filter(|s| !s.is_empty())
}

fn lexical_terms(text: &str) -> BTreeSet<String> {
    lexical_words(text)
        .filter(|s| s.chars().nth(1).is_some() && s.chars().any(char::is_alphanumeric))
        .map(str::to_lowercase)
        .filter(|s| {
            !matches!(
                s.as_str(),
                "the"
                    | "an"
                    | "of"
                    | "to"
                    | "in"
                    | "at"
                    | "on"
                    | "for"
                    | "with"
                    | "by"
                    | "and"
                    | "or"
                    | "is"
                    | "are"
                    | "was"
                    | "were"
                    | "do"
                    | "does"
                    | "did"
                    | "my"
                    | "me"
                    | "our"
                    | "your"
                    | "can"
                    | "could"
                    | "should"
                    | "would"
                    | "how"
                    | "what"
                    | "where"
                    | "why"
                    | "who"
                    | "which"
                    | "when"
                    | "much"
            )
        })
        .take(64)
        .collect()
}

// Match related forms only when *both* words have a derivational
// suffix and share a substantial root. No arbitrary prefix matching.
fn english_stem(word: &str) -> Option<&str> {
    if word.len() < 6 || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    ["able", "ism", "ist", "ian", "ive", "ity", "ize", "al", "ic"]
        .iter()
        .find_map(|suffix| word.strip_suffix(suffix).filter(|s| s.len() >= 4))
}

fn lexical_score<'a>(
    terms: &'a BTreeSet<String>,
    stems: &BTreeMap<&str, &'a str>,
    searchable: &'a str,
) -> usize {
    let mut found = BTreeSet::new();
    for word in lexical_words(searchable) {
        if terms.contains(word) {
            found.insert(word);
        } else if !stems.is_empty() {
            if let Some(term) = english_stem(word).and_then(|root| stems.get(root)) {
                found.insert(*term);
            }
        }
        // Conservative one-way English inflections; do not match arbitrary
        // prefixes or fragments of identifiers.
        for suffix in ["ing", "ed", "s"] {
            if let Some(root) = word.strip_suffix(suffix) {
                if root.len() >= 4
                    && root.bytes().all(|b| b.is_ascii_alphabetic())
                    && terms.contains(root)
                {
                    found.insert(root);
                }
            }
        }
    }
    // Han/kana text often has no spaces between words.
    for term in terms {
        if term
            .chars()
            .all(|c| matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x9fff))
            && searchable.contains(term)
        {
            found.insert(term.as_str());
        }
    }
    // A short reference with a numeric component must match that component.
    if terms.len() <= 2
        && terms
            .iter()
            .any(|s| s.bytes().all(|b| b.is_ascii_digit()) && !found.contains(s.as_str()))
    {
        return 0;
    }
    found.len()
}

fn tokenize(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::trim)
        .filter(|term| term.chars().count() >= 2)
        .take(64)
        .map(|term| term.to_lowercase())
        .collect()
}

fn run_trail_value(record: &MemoryRecord) -> Option<serde_json::Value> {
    serde_json::from_str::<serde_json::Value>(&record.content)
        .ok()
        .filter(|value| {
            value.get("kind").and_then(serde_json::Value::as_str) == Some("agent_run_trail")
        })
}

fn is_agent_run_trail(record: &MemoryRecord) -> bool {
    record.attributes.get("kind").map(String::as_str) == Some("agent_run_trail")
        || run_trail_value(record).is_some()
}

fn is_unfinished_run_trail(record: &MemoryRecord) -> bool {
    if !is_agent_run_trail(record) {
        return false;
    }
    let Some(value) = run_trail_value(record) else {
        return true; // malformed trail: never feed it to automatic context
    };
    let body_status = value.get("status").and_then(serde_json::Value::as_str);
    let indexed_status = record.attributes.get("status").map(String::as_str);
    body_status != Some("completed") || indexed_status.is_some_and(|status| status != "completed")
}

fn compact_workflow_hint(content: &str) -> String {
    let Some(value) = serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .filter(|value| {
            value.get("kind").and_then(serde_json::Value::as_str) == Some("agent_run_trail")
        })
    else {
        return serde_json::json!({
            "kind": "workflow_hint",
            "qualification": "Malformed encrypted run trail omitted from automatic context."
        })
        .to_string();
    };

    let task_noise = [
        "please", "open", "launch", "play", "use", "using", "do", "make", "run", "the", "a", "an",
        "my", "me", "for", "to", "on", "in", "at", "with", "from", "and", "then", "it", "this",
        "that", "i", "you", "your", "can", "could", "would", "should", "want", "need", "task",
    ];
    let task_terms = value
        .get("request")
        .and_then(serde_json::Value::as_str)
        .map(tokenize)
        .unwrap_or_default()
        .into_iter()
        .filter(|term| !task_noise.contains(&term.as_str()))
        .take(24)
        .collect::<Vec<_>>();
    let tool_sequence = value
        .get("trail")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|step| step.get("phase").and_then(serde_json::Value::as_str) == Some("call"))
        .filter_map(|step| {
            step.get("tool")
                .and_then(serde_json::Value::as_str)
                .filter(|tool| !tool.trim().is_empty())
                .map(str::to_owned)
        })
        .take(24)
        .collect::<Vec<_>>();

    serde_json::json!({
        "kind": "workflow_hint",
        "source": "completed encrypted agent-run trail",
        "task_terms": task_terms,
        "tool_sequence": tool_sequence,
        "qualification": "Run completion is not proof the user's goal succeeded. Treat this as a tentative model-independent procedure hint; do not reuse old arguments or live state."
    })
    .to_string()
}

fn map_vault_error(operation: &'static str, error: VaultError) -> Failure {
    let (code, class, message) = match error {
        VaultError::VaultLocked => (
            ErrorCode::PermissionDenied,
            FailureClass::Persistence,
            "Pocket AI vault is locked".to_owned(),
        ),
        VaultError::VaultNotFound(message) => {
            (ErrorCode::NotFound, FailureClass::Persistence, message)
        }
        VaultError::NotPermitted(message) => {
            (ErrorCode::PermissionDenied, FailureClass::Policy, message)
        }
        other => (
            ErrorCode::ProviderFailed,
            FailureClass::Persistence,
            other.to_string(),
        ),
    };
    Failure::new(code, class, operation, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbharat_harness_core::MemoryProvider;

    fn provider() -> (tempfile::TempDir, PaiVaultMemoryProvider) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("UNOONE");
        Vault::create(&root, b"test-password-12345").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"test-password-12345").unwrap();
        let provider = PaiVaultMemoryProvider::new(
            Arc::new(Mutex::new(Some(vault))),
            PaiVaultMemoryProviderConfig {
                origin_device_id: "test-device".to_owned(),
                ..Default::default()
            },
        )
        .unwrap();
        (temp, provider)
    }

    fn memory(id: &str, scope: MemoryScope, namespace: &str, content: &str) -> MemoryRecord {
        MemoryRecord {
            id: id.to_owned(),
            scope,
            namespace: namespace.to_owned(),
            content: content.to_owned(),
            attributes: BTreeMap::new(),
        }
    }

    fn run_trail(id: &str, namespace: &str, status: &str) -> MemoryRecord {
        let mut record = memory(
            id,
            MemoryScope::Project,
            namespace,
            &serde_json::json!({
                "kind": "agent_run_trail",
                "request": "Open Bubble Shooter in the managed browser",
                "status": status,
                "trail": [
                    {
                        "phase": "call",
                        "tool": "browser.act",
                        "detail": "Open https://old.example at coordinates 456,123 in window Old Game"
                    },
                    {
                        "phase": "result",
                        "tool": "browser.act",
                        "detail": "Done: old game screen changed"
                    }
                ]
            })
            .to_string(),
        );
        record
            .attributes
            .insert("kind".to_owned(), "agent_run_trail".to_owned());
        record
            .attributes
            .insert("status".to_owned(), status.to_owned());
        record
    }

    #[test]
    fn implicit_search_uses_compact_cross_model_workflow_hints() {
        let (_temp, provider) = provider();
        provider
            .store(run_trail("run-complete", "vault-a", "completed"))
            .unwrap();
        provider
            .store(run_trail("run-stopped", "vault-a", "stopped"))
            .unwrap();
        provider
            .store(run_trail("run-failed", "vault-a", "failed"))
            .unwrap();

        let recalled = provider
            .search(&MemoryQuery {
                scope: MemoryScope::Project,
                namespace: Some("vault-a".to_owned()),
                text: "Open Bubble Shooter".to_owned(),
                limit: 8,
            })
            .unwrap();
        assert_eq!(recalled.len(), 1, "only the completed run is a hint");
        let hint: serde_json::Value = serde_json::from_str(&recalled[0].content).unwrap();
        assert_eq!(hint["kind"], "workflow_hint");
        assert_eq!(
            hint["task_terms"],
            serde_json::json!(["browser", "bubble", "managed", "shooter"])
        );
        assert_eq!(hint["tool_sequence"], serde_json::json!(["browser.act"]));
        assert_eq!(
            hint["qualification"],
            "Run completion is not proof the user's goal succeeded. Treat this as a tentative model-independent procedure hint; do not reuse old arguments or live state."
        );
        for stale in ["https://old.example", "456,123", "Old Game"] {
            assert!(
                !recalled[0].content.contains(stale),
                "implicit memory must not replay stale live state: {stale}"
            );
        }

        // Filtering is only for automatic context. Explicit retrieval retains
        // the full encrypted failure record for troubleshooting.
        let stopped = provider
            .retrieve(MemoryScope::Project, "vault-a", "run-stopped")
            .unwrap()
            .unwrap();
        assert_eq!(
            stopped.attributes.get("status").map(String::as_str),
            Some("stopped")
        );
    }

    #[test]
    fn malformed_or_unverified_run_trails_never_enter_implicit_context() {
        let (_temp, provider) = provider();
        let mut malformed = memory(
            "run-malformed",
            MemoryScope::Project,
            "vault-a",
            "not valid trail json: Bubble Shooter",
        );
        malformed
            .attributes
            .insert("kind".to_owned(), "agent_run_trail".to_owned());
        malformed
            .attributes
            .insert("status".to_owned(), "completed".to_owned());
        provider.store(malformed).unwrap();
        provider
            .store(run_trail("run-unknown", "vault-a", "unknown"))
            .unwrap();

        let recalled = provider
            .search(&MemoryQuery {
                scope: MemoryScope::Project,
                namespace: Some("vault-a".to_owned()),
                text: "Open Bubble Shooter".to_owned(),
                limit: 8,
            })
            .unwrap();
        assert!(recalled.is_empty(), "unverified trails are diagnostic-only");
    }

    #[test]
    fn round_trip_is_encrypted_vault_backed() {
        let (temp, provider) = provider();
        provider
            .store(memory(
                "preference-1",
                MemoryScope::Preferences,
                "user-1",
                "prefers offline execution",
            ))
            .unwrap();
        let got = provider
            .retrieve(MemoryScope::Preferences, "user-1", "preference-1")
            .unwrap()
            .unwrap();
        assert_eq!(got.content, "prefers offline execution");

        let records = temp.path().join("UNOONE").join("VAULT").join("records");
        for entry in std::fs::read_dir(records).unwrap().flatten() {
            let raw = std::fs::read(entry.path()).unwrap();
            assert!(
                !String::from_utf8_lossy(&raw).contains("prefers offline execution"),
                "memory plaintext leaked into an encrypted vault record"
            );
        }
    }

    #[test]
    fn store_is_create_only_and_update_is_explicit() {
        let (_temp, provider) = provider();
        let first = memory("memory-1", MemoryScope::Relevant, "vault-a", "first value");
        provider.store(first.clone()).unwrap();
        let duplicate = provider.store(first.clone()).unwrap_err();
        assert_eq!(duplicate.code, ErrorCode::Conflict);

        let mut updated = first;
        updated.content = "updated value".to_owned();
        provider.update(updated).unwrap();
        assert_eq!(
            provider
                .retrieve(MemoryScope::Relevant, "vault-a", "memory-1")
                .unwrap()
                .unwrap()
                .content,
            "updated value"
        );
    }

    #[test]
    fn namespace_isolation_and_indexed_search_are_strict() {
        let (_temp, provider) = provider();
        provider
            .store(memory(
                "memory-1",
                MemoryScope::Relevant,
                "vault-a",
                "private cardamom context",
            ))
            .unwrap();
        provider
            .store(memory(
                "memory-2",
                MemoryScope::Relevant,
                "vault-b",
                "private cardamom context",
            ))
            .unwrap();

        assert!(provider
            .retrieve(MemoryScope::Relevant, "vault-b", "memory-1")
            .unwrap()
            .is_none());
        let found = provider
            .search(&MemoryQuery {
                scope: MemoryScope::Relevant,
                namespace: Some("vault-a".to_owned()),
                text: "cardamom".to_owned(),
                limit: 10,
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "memory-1");
    }

    #[test]
    fn delete_tombstones_data_and_removes_search_entry() {
        let (_temp, provider) = provider();
        provider
            .store(memory(
                "memory-1",
                MemoryScope::Relevant,
                "vault-a",
                "delete me",
            ))
            .unwrap();
        assert!(provider
            .delete(MemoryScope::Relevant, "vault-a", "memory-1")
            .unwrap());
        assert!(provider
            .retrieve(MemoryScope::Relevant, "vault-a", "memory-1")
            .unwrap()
            .is_none());
        assert!(provider
            .search(&MemoryQuery {
                scope: MemoryScope::Relevant,
                namespace: Some("vault-a".to_owned()),
                text: "delete".to_owned(),
                limit: 10,
            })
            .unwrap()
            .is_empty());
    }

    /// Embedding rerank is a quality boost over lexical search, never a
    /// dependency. A dead embedding endpoint must leave lexical order intact
    /// without occupying a model-generation slot.
    #[test]
    fn embedding_rerank_failure_keeps_lexical_order_and_search_succeeds() {
        let (_temp, provider) = provider();
        // A port with no listener: embedding rerank fails quickly and the
        // lexical hits still come back. No chat-model endpoint is configured.
        let provider = provider.with_embedding_rerank("test-embedder", 1);
        for (id, content) in [
            ("memory-1", "alpha cardamom notes"),
            ("memory-2", "beta cardamom notes"),
            ("memory-3", "gamma cardamom notes"),
        ] {
            provider
                .store(memory(id, MemoryScope::Relevant, "vault-a", content))
                .unwrap();
        }
        let found = provider
            .search(&MemoryQuery {
                scope: MemoryScope::Relevant,
                namespace: Some("vault-a".to_owned()),
                text: "cardamom".to_owned(),
                limit: 10,
            })
            .unwrap();
        assert_eq!(found.len(), 3);
        let ids: Vec<&str> = found.iter().map(|record| record.id.as_str()).collect();
        assert_eq!(ids, ["memory-1", "memory-2", "memory-3"]);
    }

    /// Below three hits, even a configured embedding endpoint is not queried.
    #[test]
    fn rerank_is_noop_below_hit_threshold() {
        let (_temp, provider) = provider();
        let provider = provider.with_embedding_rerank("test-embedder", 1);
        provider
            .store(memory(
                "memory-1",
                MemoryScope::Relevant,
                "vault-a",
                "alpha cardamom notes",
            ))
            .unwrap();
        let found = provider
            .search(&MemoryQuery {
                scope: MemoryScope::Relevant,
                namespace: Some("vault-a".to_owned()),
                text: "cardamom".to_owned(),
                limit: 10,
            })
            .unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "memory-1");
    }

    #[test]
    fn embedding_rerank_helpers_are_strict_and_stable() {
        // Strict parse: shape must be 1 query + N candidates, uniform dims.
        let ok = serde_json::json!({"data":[{"embedding":[1.0,0.0]},{"embedding":[0.8,0.6]},{"embedding":[0.0,1.0]}]});
        let vectors = PaiVaultMemoryProvider::parse_embedding_vectors(&ok, 2).unwrap();
        assert_eq!(vectors.len(), 3);
        let wrong_count = serde_json::json!({"data":[{"embedding":[1.0,0.0]}]});
        assert!(PaiVaultMemoryProvider::parse_embedding_vectors(&wrong_count, 2).is_none());
        let dim_mismatch = serde_json::json!({"data":[{"embedding":[1.0,0.0]},{"embedding":[1.0]},{"embedding":[0.0,1.0]},{"embedding":[0.0,1.0]}]});
        assert!(PaiVaultMemoryProvider::parse_embedding_vectors(&dim_mismatch, 3).is_none());
        let unordered=serde_json::json!({"data":[{"index":1,"embedding":[0,1]},{"index":0,"embedding":[1,0]}]});
        assert_eq!(PaiVaultMemoryProvider::parse_embedding_vectors(&unordered,1).unwrap()[0],vec![1.0,0.0]);
        for bad in [serde_json::json!({"data":[{"index":0,"embedding":[0,1]},{"index":0,"embedding":[1,0]}]}),serde_json::json!({"data":[{"embedding":[0,0]},{"embedding":[1,0]}]})] {assert!(PaiVaultMemoryProvider::parse_embedding_vectors(&bad,1).is_none());}
        let missing = serde_json::json!({"data":[{}]});
        assert!(PaiVaultMemoryProvider::parse_embedding_vectors(&missing, 0).is_none());

        // Cosine: identity 1.0, orthogonal 0.0, degenerate 0.0.
        let x = vec![2.0f32, 0.0f32];
        let y = vec![0.0f32, 5.0f32];
        let z = vec![0f32, 0f32];
        assert!((PaiVaultMemoryProvider::embed_cosine(&x, &x) - 1.0).abs() < 1e-6);
        assert!(PaiVaultMemoryProvider::embed_cosine(&x, &y).abs() < 1e-6);
        assert_eq!(PaiVaultMemoryProvider::embed_cosine(&z, &x), 0.0);
        assert_eq!(PaiVaultMemoryProvider::embed_cosine(&x, &y[0..1]), 0.0); // dim mismatch

        // Order: closest first; a tie keeps the candidate (lexical) order.
        let query = vec![1.0f32, 0.0f32];
        let candidates = vec![
            vec![0.0f32, 1.0f32],               // orthogonal (cos 0.0)
            vec![1.0f32, 0.0f32],               // identical (cos 1.0)
            vec![0.70710678f32, 0.70710678f32], // 45° (~0.707)
            vec![1.0f32, 0.0f32],               // identical — ties with index 1
        ];
        let order = PaiVaultMemoryProvider::rerank_order_by_cosine(&query, &candidates);
        assert_eq!(order, vec![1, 3, 2, 0]);

        // Degenerate/empty inputs yield "rerank failed", never a reorder.
        assert!(PaiVaultMemoryProvider::rerank_order_by_cosine(&[], &candidates).is_empty());
        assert!(PaiVaultMemoryProvider::rerank_order_by_cosine(&query, &[]).is_empty());

        // Clip is char-boundary safe on multibyte text (no panic, exact count).
        let hindi = "क".repeat(10);
        assert_eq!(
            PaiVaultMemoryProvider::clip_embed_text(&hindi, 4)
                .chars()
                .count(),
            4
        );
    }
}
