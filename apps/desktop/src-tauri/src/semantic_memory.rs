#![allow(dead_code)]
// Semantic chat memory — the recall lane that answers "what did we discuss
// about X?" for anything older than the recency window. Each persisted chat
// turn gains a sibling EMBEDDING record (768-dim f32, model-native dims) in
// the SAME encrypted vault (RecordType::Memory + kind tag, matching the
// ChatTurn = MESSAGE + kind pattern). Vectors derive turn CONTENT, not any
// chat model's hidden state, so they stay valid across model switches,
// loads and offloads; they live inside the vault envelope because plaintext
// embeddings leak conversation semantics (a 768-dim vector can be inverted
// to recover wording). Sync stays content-only: vectors are derived data.
//
// Recall is brute-force cosine (no ANN index): O(records × dimension),
// plus metadata enumeration, decryption and source validation. The Vault
// remains the single canonical store. 768 dims (full, model-native) are kept rather
// than a truncated MRL store because Matryoshka truncation is one-way from
// the top: 768 can become 256 or 128 later at zero cost, 256 can never
// re-grow. Each raw vector is 3072 bytes before JSON and encryption.

use serde::{Deserialize, Serialize};
use unoone_vault_core::{Record, RecordType, Vault};

use crate::documents;
use std::{path::Path, sync::Mutex};

/// Discriminator inside decrypted MEMORY content — recall must never treat
/// another writer's Memory records (knowledge-catalog postings) as vectors.
pub const TURN_EMBEDDING_KIND: &str = "turn_embedding";
/// Bump for any incompatible change. Rebuild derived rows rather than guessing.
pub const TURN_EMBEDDING_SCHEMA: u32 = 1;
/// The embedding model identity that produced the stored vectors. A change
/// of this string means a re-embed migration, never silent mixing: recall
/// only compares vectors whose model_id matches the current store model.
pub const SEMANTIC_MODEL_ID: &str = "embeddinggemma-2-270m-q8_0";
/// Model-native dims (EmbeddingGemma-2 text module, MRL layer 0).
pub const EMBED_DIM: usize = 768;

/// Retrieval-side task prefixes (EmbeddingGemma-2 prompt format, from the
/// developer guide). The doc side prefixes every stored turn; the query side
/// prefixes the recall request. Mismatched prefixes measurably drop quality.
pub const DOC_PREFIX: &str = "title: none | text: ";
pub const QUERY_PREFIX: &str = "task: search result | query: ";

/// One persisted turn embedding, as stored (encrypted) in the vault as a
/// MEMORY record. `turn_record_id` links to the MESSAGE record it describes;
/// the sibling record is never the turn itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnEmbedding {
    pub kind: String,
    pub schema: u32,
    /// The chat turn this vector describes (the Message record id).
    pub turn_record_id: String,
    pub session_id: String,
    /// Authenticated source transaction, revision and content digest. Legacy
    /// rows lack this optional field; new rows retire on same-id edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_version: Option<(String, u32, String)>,
    /// Which embedding model produced these vectors — recall never mixes
    /// spaces (a cosine across two models is a number, not a similarity).
    pub model_id: String,
    pub dim: u32,
    /// Model-native f32 dims.
    pub embedding: Vec<f32>,
    /// ISO 8601 — when the embedding was computed.
    pub created_at: String,
}

/// A scored recall hit ready to splice into conversation context.
#[derive(Debug, Clone, Serialize)]
pub struct SemanticHit {
    pub turn_record_id: String,
    pub session_id: String,
    pub timestamp: String,
    pub score: f32,
}

/// Create a new embedding record for one chat turn.
pub fn turn_embedding_new(
    turn_record_id: &str,
    session_id: &str,
    embedding: Vec<f32>,
) -> TurnEmbedding {
    TurnEmbedding {
        kind: TURN_EMBEDDING_KIND.to_string(),
        schema: TURN_EMBEDDING_SCHEMA,
        turn_record_id: turn_record_id.to_string(),
        session_id: session_id.to_string(),
        source_version: None,
        model_id: SEMANTIC_MODEL_ID.to_string(),
        dim: embedding.len() as u32,
        embedding,
        created_at: chrono::Utc::now().to_rfc3339(),
    }
}

fn current_vector(record: &TurnEmbedding) -> bool {
    record.kind == TURN_EMBEDDING_KIND
        && record.schema == TURN_EMBEDDING_SCHEMA
        && record.model_id == SEMANTIC_MODEL_ID
        && record.dim as usize == EMBED_DIM
        && valid_vector(&record.embedding)
}
fn valid_vector(values: &[f32]) -> bool {
    values.len() == EMBED_DIM
        && values.iter().all(|v| v.is_finite())
        && values.iter().any(|v| *v != 0.0)
}

// Minimal projection of ChatTurn for the index. Optional personal/task fields
// are not needed and never become part of a vector's identity.
#[derive(Deserialize, PartialEq)]
struct SourceTurn {
    kind: String,
    session_id: String,
    user_message: String,
    assistant_message: String,
    #[serde(default)]
    timestamp: String,
    #[serde(skip)]
    version: (String, u32, String),
}

fn live_turn(vault: &Vault, id: &str) -> Option<SourceTurn> {
    let (meta, bytes) = vault.read_record(id).ok()?;
    if meta.tombstone
        || meta.record_id != id
        || meta.record_type != RecordType::Message
        || meta.parent_record_id.is_some()
    {
        return None;
    }
    let mut turn: SourceTurn = serde_json::from_slice(&bytes).ok()?;
    turn.version = (meta.transaction_id, meta.revision, meta.content_hash);
    (turn.kind == "chat_turn").then_some(turn)
}

/// Recheck the source under the same exclusive vault borrow as the write.
/// An embed request may have been in flight when its thread was deleted.
pub fn save_turn_embedding_to_vault(
    vault: &mut Vault,
    record: &TurnEmbedding,
) -> Result<String, String> {
    commit(vault, record.clone(), None, &|| true)
}

fn commit(
    vault: &mut Vault,
    mut record: TurnEmbedding,
    expected: Option<&SourceTurn>,
    current: &dyn Fn() -> bool,
) -> Result<String, String> {
    if !current_vector(&record) {
        return Err(
            "Embedding identity, schema, dimension or numerical value is incompatible".to_owned(),
        );
    }
    let turn = live_turn(vault, &record.turn_record_id).ok_or("Missing embedding source")?;
    if turn.session_id != record.session_id
        || expected.is_some_and(|old| old != &turn)
        || record
            .source_version
            .as_ref()
            .is_some_and(|v| v != &turn.version)
    {
        return Err("Embedding has no live matching chat turn".into());
    }
    record.source_version = Some(turn.version);
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let record_id = rec.record_id.clone();
    let content =
        serde_json::to_vec(&record).map_err(|e| format!("Turn embedding encode failed: {}", e))?;
    if !current() {
        return Err("Embedding session expired".into());
    }
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Embedding write failed: {}", e))?;
    Ok(record_id)
}

/// Cosine similarity with honest degeneracy handling: a zero vector or a
/// non-finite input or length mismatch returns 0.0 (never invents similarity).
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f64;
    let mut norm_a = 0.0f64;
    let mut norm_b = 0.0f64;
    for (x, y) in a.iter().zip(b.iter()) {
        dot += *x as f64 * *y as f64;
        norm_a += *x as f64 * *x as f64;
        norm_b += *y as f64 * *y as f64;
    }
    let norm = norm_a.sqrt() * norm_b.sqrt();
    if !dot.is_finite() || !norm.is_finite() || norm <= 0.0 {
        return 0.0;
    }
    ((dot / norm) as f32).clamp(-1.0, 1.0)
}

/// Tombstone every TurnEmbedding Memory record whose turn_record_id is in
/// `deleted_turn_ids` (audit A3 gap #2: thread deletions must also retire
/// their turn embeddings, or the encrypted orphans persist forever and every
/// recall pays an unbounded decrypt scan). Returns the tombstoned count.
pub(crate) fn tombstone_turn_embeddings_by_turns(
    vault_root: &std::path::Path,
    vault: &mut Vault,
    deleted_turn_ids: &[String],
) -> u32 {
    if deleted_turn_ids.is_empty() {
        return 0;
    }
    let deleted: std::collections::BTreeSet<&str> =
        deleted_turn_ids.iter().map(String::as_str).collect();
    let mut tombstoned = 0u32;
    for entry in documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        let _ = &record; // tombstone state is double-checked after parse
        let Ok(embed) = serde_json::from_slice::<TurnEmbedding>(&plaintext) else {
            continue;
        };
        if record.tombstone {
            continue;
        }
        if embed.kind != TURN_EMBEDDING_KIND {
            continue;
        }
        if !deleted.contains(embed.turn_record_id.as_str()) {
            continue;
        }
        if vault
            .delete_record(&entry.record_id, "DESKTOP", "semantic-memory")
            .is_ok()
        {
            tombstoned += 1;
        }
    }
    tombstoned
}

// Order by actual instants, not lexical RFC3339 strings. Equal computation
// times use write time, then stable record id, never directory enumeration.
pub(crate) type Version = (
    chrono::DateTime<chrono::FixedOffset>,
    chrono::DateTime<chrono::FixedOffset>,
    String,
);
fn read_embedding(vault: &Vault, id: &str) -> Option<(Version, TurnEmbedding)> {
    let Ok((record, plaintext)) = vault.read_record(id) else {
        return None;
    };
    if record.tombstone || record.record_type != RecordType::Memory || record.record_id != id {
        return None;
    }
    let Ok(embed) = serde_json::from_slice::<TurnEmbedding>(&plaintext) else {
        return None;
    };
    if !current_vector(&embed)
        || !live_turn(vault, &embed.turn_record_id).is_some_and(|turn| {
            turn.session_id == embed.session_id
                && !embed
                    .source_version
                    .as_ref()
                    .is_some_and(|v| v != &turn.version)
        })
    {
        return None;
    }
    let (Ok(computed), Ok(written)) = (
        chrono::DateTime::parse_from_rfc3339(&embed.created_at),
        chrono::DateTime::parse_from_rfc3339(&record.created_at),
    ) else {
        return None;
    };
    let version = (computed, written, record.record_id);
    Some((version, embed))
}
fn load_turn_embeddings(
    vault_root: &std::path::Path,
    vault: &Vault,
) -> std::collections::HashMap<String, (Version, TurnEmbedding)> {
    let mut out = std::collections::HashMap::new();
    for entry in documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Some((version, embed)) = read_embedding(vault, &entry.record_id) else {
            continue;
        };
        if out
            .get(&embed.turn_record_id)
            .is_some_and(|(old, _)| old >= &version)
        {
            continue;
        }
        out.insert(embed.turn_record_id.clone(), (version, embed));
    }
    out
}

/// Semantic recall: cosine top-k over stored turn embeddings for one query
/// vector, one live embedding per turn (the newest record wins when a turn
/// was re-embedded). `min_score` gates noise (cosine alone is not proof of
/// relevance; 0.30 keeps clearly unrelated turns out of the prompt).
/// Timestamps are the embedding records' created_at — the caller resolves
/// the chat turn's own timestamp when it loads the turn content.
pub fn recall_semantic(
    vault_root: &std::path::Path,
    vault: &Vault,
    query_embedding: &[f32],
    k: usize,
    min_score: f32,
) -> Vec<SemanticHit> {
    rank_checked(vault_root, query_embedding, k, min_score, |id| {
        Some(read_embedding(vault, id))
    })
    .unwrap_or_default()
    .into_iter()
    .map(|(_, hit)| hit)
    .collect()
}

fn rank_checked(
    root: &Path,
    query: &[f32],
    k: usize,
    min_score: f32,
    mut read: impl FnMut(&str) -> Option<Option<(Version, TurnEmbedding)>>,
) -> Option<Vec<(Version, SemanticHit)>> {
    if k == 0 || !min_score.is_finite() || !valid_vector(query) {
        return Some(Vec::new());
    }
    let mut best = std::collections::HashMap::<String, (Version, SemanticHit)>::new();
    for entry in documents::scan_record_metadata(root) {
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Some((version, embed)) = read(&entry.record_id)? else {
            continue;
        };
        if best
            .get(&embed.turn_record_id)
            .is_some_and(|(old, _)| old >= &version)
        {
            continue;
        }
        // Newest wins BEFORE thresholding, even if the newer score is lower.
        let hit = SemanticHit {
            score: cosine(query, &embed.embedding),
            turn_record_id: embed.turn_record_id,
            session_id: embed.session_id,
            timestamp: embed.created_at,
        };
        best.insert(hit.turn_record_id.clone(), (version, hit));
    }
    let mut hits: Vec<_> = best
        .into_values()
        .filter(|(_, h)| h.score.is_finite() && h.score >= min_score)
        .collect();
    hits.sort_by(|(_, a), (_, b)| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.turn_record_id.cmp(&b.turn_record_id))
    });
    hits.truncate(k);
    Some(hits)
}

pub(crate) fn winner_valid(
    vault: &Vault,
    version: &Version,
    hit: &SemanticHit,
    query: &[f32],
) -> bool {
    read_embedding(vault, &version.2).is_some_and(|(now, embed)| {
        &now == version
            && embed.turn_record_id == hit.turn_record_id
            && embed.session_id == hit.session_id
            && cosine(query, &embed.embedding) == hit.score
    })
}

type SharedVault = Mutex<Option<Vault>>;

pub(crate) struct Session {
    id: String,
    root: std::path::PathBuf,
}

impl Session {
    pub(crate) fn capture(vault: &Vault, root: &Path) -> Option<Self> {
        if !vault.is_unlocked() || vault.vault_root() != root {
            return None;
        }
        Some(Self {
            id: vault.vault_id()?.to_owned(),
            root: root.to_owned(),
        })
    }

    fn matches(&self, vault: &Vault) -> bool {
        vault.is_unlocked()
            && vault.vault_root() == self.root.as_path()
            && vault.vault_id() == Some(self.id.as_str())
    }
}

// A single unlock, never just a path. Check the lock epoch even when a
// lock request is waiting on the authority mutex, and again after inference.
struct Pass<'a> {
    vault: &'a SharedVault,
    session: &'a Session,
    current: &'a dyn Fn() -> bool,
}

impl Pass<'_> {
    fn access<T>(&self, f: impl FnOnce(&mut Vault) -> T) -> Option<T> {
        let mut guard = self.vault.lock().ok()?;
        let vault = guard.as_mut()?;
        if !(self.current)() || !self.session.matches(vault) {
            return None;
        }
        Some(f(vault))
    }

    // Enumerate encrypted envelopes without blocking lock. Never decrypt more
    // than one candidate and its source under a single acquisition. Return
    // IDs only; do not hold hundreds of decrypted turns while the service runs.
    fn pending(&self) -> Option<Vec<String>> {
        self.access(|_| ())?;
        let mut entries = documents::scan_record_metadata(&self.session.root);
        let mut indexed = std::collections::HashSet::new();
        for entry in &entries {
            if !entry.tombstone && entry.record_type == RecordType::Memory {
                if let Some(id) = self.access(|v| {
                    read_embedding(v, &entry.record_id).map(|(_, e)| e.turn_record_id)
                })? {
                    indexed.insert(id);
                }
            }
        }
        entries.retain(|e| {
            !e.tombstone
                && e.record_type == RecordType::Message
                && e.parent_record_id.is_none()
                && !indexed.contains(&e.record_id)
        });
        entries.sort_unstable_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.record_id.cmp(&b.record_id))
        });
        Some(entries.into_iter().map(|e| e.record_id).collect())
    }

    // Startup and inference are separately cancellable. The optional identity
    // side effect runs even on service failure, never on stale authority/data.
    fn settle(
        &self,
        id: &str,
        source: &SourceTurn,
        start: impl FnOnce() -> Option<u16>,
        infer: impl FnOnce(u16, &SourceTurn) -> Option<Vec<f32>>,
        identity: impl FnOnce(&mut Vault, &SourceTurn),
    ) {
        let fresh = || self.access(|v| live_turn(v, id).as_ref() == Some(source)) == Some(true);
        if !fresh() {
            return;
        }
        let vector = start().and_then(|port| {
            if !fresh() {
                return None;
            }
            infer(port, source)
        });
        self.access(|v| {
            if live_turn(v, id).as_ref() != Some(source) || !(self.current)() {
                return;
            }
            identity(v, source);
            if let Some(vector) = vector {
                let record = turn_embedding_new(id, &source.session_id, vector);
                let _ = commit(v, record, Some(source), self.current);
            }
        });
    }

    fn warm(
        &self,
        pending: bool,
        rescue: bool,
        start: impl FnOnce() -> Option<u16>,
    ) -> Option<u16> {
        if !pending && !rescue {
            return None;
        }
        self.access(|_| ())?;
        start()
    }

    fn run(
        &self,
        ids: Vec<String>,
        limit: usize,
        mut infer: impl FnMut(&str, &SourceTurn) -> Option<Vec<f32>>,
    ) -> usize {
        self.run_checked(ids, limit, &mut infer, || true)
    }

    fn run_checked(
        &self,
        ids: Vec<String>,
        limit: usize,
        mut infer: impl FnMut(&str, &SourceTurn) -> Option<Vec<f32>>,
        mut healthy: impl FnMut() -> bool,
    ) -> usize {
        let mut failures = 0;
        let mut indexed = 0;
        let mut remaining = limit.min(500);
        for id in ids {
            if remaining == 0 {
                break;
            }
            let Some(snapshot) = self.access(|v| live_turn(v, &id)) else {
                break;
            };
            let Some(turn) = snapshot else { continue };
            remaining -= 1;
            // No guard survives access(), including across server startup.
            if !(self.current)() {
                break;
            }
            let Some(vector) = infer(&id, &turn).filter(|v| valid_vector(v)) else {
                // One rejected input must not strand every younger turn.
                failures += 1;
                if failures >= 3 || !(self.current)() || !healthy() {
                    break;
                }
                continue;
            };
            failures = 0;
            let record = turn_embedding_new(&id, &turn.session_id, vector);
            let Some(saved) = self.access(|v| {
                // Same id + same session is insufficient: a sync/import can
                // replace the body while the vector is in flight.
                commit(v, record, Some(&turn), self.current).is_ok()
            }) else {
                break;
            };
            if saved {
                indexed += 1;
            }
        }
        indexed
    }
}

/// The turn-embedding backlog sweep's enumeration: recent chat turn records
/// WITH their vault record ids, oldest first. (recall_chat_turns does not
/// expose ids and must not change.)
pub fn list_recent_chat_turn_records(
    vault_root: &std::path::Path,
    vault: &Vault,
    limit: usize,
) -> Vec<(String, crate::chat_memory::ChatTurn)> {
    let ids = recent_turn_ids(vault_root, limit);
    let mut records = Vec::new();
    for id in ids {
        let Ok((record, plaintext)) = vault.read_record(&id) else {
            continue;
        };
        if record.tombstone
            || record.record_id != id
            || record.record_type != RecordType::Message
            || record.parent_record_id.is_some()
        {
            continue;
        }
        match serde_json::from_slice::<crate::chat_memory::ChatTurn>(&plaintext) {
            Ok(turn) if turn.kind == crate::chat_memory::CHAT_TURN_KIND => {
                records.push((id, turn));
            }
            _ => continue,
        }
    }
    records
}

fn recent_turn_ids(vault_root: &Path, limit: usize) -> Vec<String> {
    let limit = limit.clamp(1, 500);
    let mut entries = documents::scan_record_metadata(vault_root)
        .into_iter()
        .filter(|entry| {
            !entry.tombstone
                && entry.parent_record_id.is_none()
                && entry.record_type == RecordType::Message
        })
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    let start = entries.len().saturating_sub(limit);
    entries
        .into_iter()
        .skip(start)
        .map(|e| e.record_id)
        .collect()
}

use std::sync::Arc;

// Bind both the delayed boot sweep and the existing fire-and-forget save
// entry point to the desktop's actual lock epoch. No vault keys or turn data
// live in this registration. Re-registering also invalidates an older pass.
pub(crate) struct DesktopPass {
    pub(crate) chat_save_token: String,
    app: tauri::AppHandle,
    epoch: u64,
    warm_queued: std::sync::atomic::AtomicBool,
    session: Session,
}
static ACTIVE: Mutex<Option<Arc<DesktopPass>>> = Mutex::new(None);

pub(crate) fn active_pass() -> Option<Arc<DesktopPass>> {
    let pass = ACTIVE.lock().ok()?.clone()?;
    pass.current().then_some(pass)
}

pub(crate) fn begin_unlock(
    app: &tauri::AppHandle,
    vault: &Vault,
    root: &str,
    epoch: u64,
    shared: Arc<SharedVault>,
) {
    let pass = Session::capture(vault, Path::new(root)).map(|session| {
        Arc::new(DesktopPass {
            chat_save_token: uuid::Uuid::new_v4().to_string(),
            app: app.clone(),
            epoch,
            warm_queued: Default::default(),
            session,
        })
    });
    let Ok(mut active) = ACTIVE.lock() else {
        return;
    };
    *active = pass.clone();
    drop(active);
    let Some(pass) = pass else { return };
    // Independent of index size, identity backfill, rescue flags and first
    // chat. Give the primary boot a head start before sharing its gate.
    pass.request_warm(std::time::Duration::from_secs(2));
    let _ = std::thread::Builder::new()
        .name("semantic-backfill".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(10));
            let swept = sweep_identity(&shared, &pass.session, &|| pass.current());
            crate::boot_trace::mark_detail(
                "identity backfill",
                if swept {
                    "owner identity captured from history"
                } else {
                    "no new identity fact"
                },
            );
            let indexed = pass.sweep_unindexed_turns(&shared, 200);
            crate::boot_trace::mark_detail(
                "semantic backfill",
                &format!("indexed {} turn(s) this pass", indexed),
            );
        });
}

impl DesktopPass {
    fn ensure_service(&self) -> Option<u16> {
        use tauri::Manager;
        if let Some(pair) = crate::activation::open(&self.session.root).ok()? {
            // A combined cold-pair reservation must precede secondary startup.
            // The health callback queues another warm after the primary publishes.
            self.app
                .state::<crate::llama::ModelManagerState>()
                .resident_pair(&pair)?;
        }
        crate::embed_runtime::ensure_embed_server(&self.app, self.session.root.to_str()?, || {
            self.current()
        })
    }

    pub(crate) fn request_warm(self: &Arc<Self>, delay: std::time::Duration) {
        use std::sync::atomic::Ordering::SeqCst;
        if self.warm_queued.swap(true, SeqCst) {
            return;
        }
        let active = self.clone();
        let spawned = std::thread::Builder::new()
            .name("semantic-warm".into())
            .spawn(move || {
                std::thread::sleep(delay);
                if active.current() {
                    let _ = active.ensure_service();
                }
                active.warm_queued.store(false, SeqCst);
            });
        if spawned.is_err() {
            self.warm_queued.store(false, SeqCst);
        }
    }

    // Score one authenticated record at a time. Keep only scores and
    // versions, not an entire decrypted vector index. Revalidate winners
    // under the final authority guard before resolving plaintext.
    pub(crate) fn rank(
        &self,
        vault: &SharedVault,
        query: &[f32],
        k: usize,
        min_score: f32,
    ) -> Option<Vec<(Version, SemanticHit)>> {
        let pass = Pass {
            vault,
            session: &self.session,
            current: &|| self.current(),
        };
        pass.access(|_| ())?;
        rank_checked(&self.session.root, query, k, min_score, |id| {
            pass.access(|v| read_embedding(v, id))
        })
    }

    pub(crate) fn current(&self) -> bool {
        use tauri::Manager;
        self.app
            .state::<crate::DesktopVaultState>()
            .lock_epoch
            .load(std::sync::atomic::Ordering::SeqCst)
            == self.epoch
            && ACTIVE
                .lock()
                .is_ok_and(|active| active.as_deref().is_some_and(|p| std::ptr::eq(p, self)))
    }

    pub(crate) fn valid(&self, vault: &Vault) -> bool {
        self.current() && self.session.matches(vault)
    }

    pub(crate) fn schedule_turn(
        self: &Arc<Self>,
        saved: &Vault,
        shared: Arc<SharedVault>,
        id: String,
    ) {
        if !self.valid(saved) {
            return;
        }
        let Some(source) = live_turn(saved, &id) else {
            return;
        };
        let active = self.clone();
        let _ = std::thread::Builder::new()
            .name("semantic-embed".into())
            .spawn(move || {
                let pass = Pass {
                    vault: &shared,
                    session: &active.session,
                    current: &|| active.current(),
                };
                pass.settle(
                    &id,
                    &source,
                    || {
                        active
                            .ensure_service()
                            .or_else(|| crate::embed_runtime::wait_for_warm(|| active.current()))
                    },
                    |port, turn| embed(&crate::embed_client::EmbedClient::new(port), turn),
                    |v, turn| {
                        crate::owner_identity::capture_turn_identity(
                            v,
                            &id,
                            &turn.user_message,
                            &turn.session_id,
                            &turn.timestamp,
                            pass.current,
                        );
                    },
                );
            });
    }

    fn sweep_unindexed_turns(&self, vault: &SharedVault, max_turns: usize) -> usize {
        let pass = Pass {
            vault,
            session: &self.session,
            current: &|| self.current(),
        };
        let Some(ids) = pass.pending() else { return 0 };
        let rescue = std::env::var("UNOONE_SEMANTIC_RESCUE").as_deref() == Ok("1");
        let Some(port) = pass.warm(!ids.is_empty(), rescue, || {
            self.ensure_service()
                .or_else(|| crate::embed_runtime::wait_for_warm(|| self.current()))
        }) else {
            return 0;
        };
        let client = crate::embed_client::EmbedClient::new(port);
        pass.run_checked(
            ids,
            max_turns,
            |_, turn| embed(&client, turn),
            || client.health(500),
        )
    }
}

pub(crate) fn sweep_identity(
    vault: &SharedVault,
    session: &Session,
    current: &dyn Fn() -> bool,
) -> bool {
    let pass = Pass {
        vault,
        session,
        current,
    };
    if pass.access(|_| ()).is_none() {
        return false;
    }
    let ids = recent_turn_ids(&session.root, 500);
    let mut seen = std::collections::HashSet::new();
    // Yield authority between history reads. Only retain candidate names
    // and their provenance, not hundreds of plaintext conversations.
    let mut counts = std::collections::BTreeMap::new();
    for id in ids.into_iter().rev() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(snapshot) = pass.access(|v| live_turn(v, &id)) else {
            return false;
        };
        let Some(turn) = snapshot else { continue };
        if crate::owner_identity::extract_identity_name(&turn.user_message).is_some() {
            return pass
                .access(|v| {
                    live_turn(v, &id).as_ref() == Some(&turn)
                        && crate::owner_identity::capture_turn_identity(
                            v,
                            &id,
                            &turn.user_message,
                            &turn.session_id,
                            &turn.timestamp,
                            pass.current,
                        )
                })
                .unwrap_or(false);
        }
        if let Some(name) = crate::owner_identity::assistant_name(&turn.assistant_message) {
            let refs = counts
                .entry(name.to_ascii_lowercase())
                .or_insert_with(Vec::new);
            refs.push((id, turn.version));
        }
    }
    // Revalidate the three corroborating sources together, not merely the
    // last echo. No assistant backfill may replace an existing identity.
    if let Some((name, refs)) = counts.into_iter().max_by_key(|(_, refs)| refs.len()) {
        if refs.len() < 3 {
            return false;
        }
        return pass
            .access(|v| {
                let mut latest = None;
                for (id, version) in refs.iter().take(3) {
                    let Some(turn) = live_turn(v, id) else {
                        return false;
                    };
                    if &turn.version != version {
                        return false;
                    }
                    latest.get_or_insert((id, turn));
                }
                let Some((id, turn)) = latest else {
                    return false;
                };
                let Some(original) = crate::owner_identity::assistant_name(&turn.assistant_message)
                else {
                    return false;
                };
                original.eq_ignore_ascii_case(&name)
                    && crate::owner_identity::backfill_echo(
                        v,
                        id,
                        original,
                        &turn.session_id,
                        &turn.timestamp,
                        pass.current,
                    )
            })
            .unwrap_or(false);
    }
    false
}

fn embed(client: &crate::embed_client::EmbedClient, turn: &SourceTurn) -> Option<Vec<f32>> {
    let text = crate::embed_client::embed_turn_text(&turn.user_message, &turn.assistant_message);
    client.embed_texts(&[text]).ok()?.pop()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vault(dir_path: &std::path::Path) -> (Vault, std::path::PathBuf) {
        let vault_root = dir_path.join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-semantic-memory-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-semantic-memory-pw").unwrap();
        (vault, vault_root)
    }

    fn vec_at(index: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; EMBED_DIM];
        v[index] = 1.0;
        v
    }

    fn fixture_turn(vault: &mut Vault, day: usize) -> String {
        let mut turn = Record::new(RecordType::Message, "TEST", "fixture");
        turn.created_at = format!("2025-01-{day:02}T00:00:00Z");
        let id = turn.record_id.clone();
        let body = serde_json::json!({"kind":"chat_turn","schema":1,"session_id":"thread","user_message":"question","assistant_message":"answer","timestamp":turn.created_at});
        vault
            .write_record(turn, &serde_json::to_vec(&body).unwrap())
            .unwrap();
        id
    }

    #[test]
    fn rescue_warms_empty_index_and_bad_inputs_do_not_strand_the_queue() {
        let dir = tempfile::tempdir().unwrap();
        let (mut v, root) = test_vault(dir.path());
        let ids: Vec<_> = (1..=5).map(|day| fixture_turn(&mut v, day)).collect();
        let session = Session::capture(&v, &root).unwrap();
        let shared = Mutex::new(Some(v));
        let valid = std::cell::Cell::new(true);
        let pass = Pass {
            vault: &shared,
            session: &session,
            current: &|| valid.get(),
        };
        let mut attempts = 0;
        assert_eq!(
            pass.run_checked(
                ids.clone(),
                5,
                |_, _| {
                    attempts += 1;
                    None
                },
                || false
            ),
            0
        );
        assert_eq!(attempts, 1);
        attempts = 0;
        assert_eq!(
            pass.run_checked(
                ids.clone(),
                5,
                |_, _| {
                    attempts += 1;
                    None
                },
                || true
            ),
            0
        );
        assert_eq!(attempts, 3);
        assert_eq!(
            pass.run(ids.clone(), 5, |id, _| (id != ids[0]).then(|| vec_at(0))),
            4
        );
        assert_eq!(
            pass.run(pass.pending().unwrap(), 5, |_, _| Some(vec_at(0))),
            1
        );
        assert!(pass.pending().unwrap().is_empty());
        assert_eq!(pass.warm(false, false, || panic!()), None);
        assert_eq!(
            pass.warm(false, true, || {
                assert!(shared.try_lock().is_ok());
                Some(42)
            }),
            Some(42)
        );
        valid.set(false);
        assert_eq!(pass.warm(false, true, || panic!()), None);
    }

    #[test]
    fn settled_identity_and_vector_share_epoch_and_source_guards() {
        let dir = tempfile::tempdir().unwrap();
        let (mut v, root) = test_vault(dir.path());
        let id = fixture_turn(&mut v, 1);
        let session = Session::capture(&v, &root).unwrap();
        let source = live_turn(&v, &id).unwrap();
        let shared = Mutex::new(Some(v));
        let valid = std::cell::Cell::new(true);
        let pass = Pass {
            vault: &shared,
            session: &session,
            current: &|| valid.get(),
        };
        pass.settle(
            &id,
            &source,
            || Some(42),
            |_, _| {
                let mut guard = shared.try_lock().unwrap();
                let v = guard.as_mut().unwrap();
                v.lock().unwrap();
                valid.set(false);
                v.unlock(b"synthetic-semantic-memory-pw").unwrap();
                Some(vec_at(0))
            },
            |_, _| panic!("identity after relock"),
        );
        valid.set(true);
        let other = tempfile::tempdir().unwrap();
        let (mut replacement, other_root) = test_vault(other.path());
        pass.settle(
            &id,
            &source,
            || Some(42),
            |_, _| {
                let mut guard = shared.try_lock().unwrap();
                std::mem::swap(guard.as_mut().unwrap(), &mut replacement);
                Some(vec_at(0))
            },
            |_, _| panic!("identity after swap"),
        );
        assert!(
            load_turn_embeddings(&other_root, shared.lock().unwrap().as_ref().unwrap()).is_empty()
        );
        *shared.lock().unwrap() = Some(replacement);
        assert_eq!(pass.pending().unwrap(), vec![id.clone()]);
        let mut captured = false;
        pass.settle(
            &id,
            &source,
            || None,
            |_, _| panic!(),
            |_, _| captured = true,
        );
        assert!(captured);
        pass.settle(
            &id,
            &source,
            || Some(42),
            |_, _| {
                shared
                    .try_lock()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .delete_record(&id, "TEST", "fixture")
                    .unwrap();
                Some(vec_at(0))
            },
            |_, _| panic!("identity after deletion"),
        );
        assert!(!documents::scan_record_metadata(&root)
            .iter()
            .any(|e| e.record_type == RecordType::Memory));
    }

    #[test]
    fn sweep_reaches_older_turns_and_rejects_late_commits() {
        let dir = tempfile::tempdir().unwrap();
        let (mut v, root) = test_vault(dir.path());
        let ids: Vec<_> = (1..=4).map(|day| fixture_turn(&mut v, day)).collect();
        let make = |i: usize| turn_embedding_new(&ids[i], "thread", vec_at(0));
        for i in [2, 3] {
            save_turn_embedding_to_vault(&mut v, &make(i)).unwrap();
        }
        let session = Session::capture(&v, &root).unwrap();
        let shared = Mutex::new(Some(v));
        let pass = Pass {
            vault: &shared,
            session: &session,
            current: &|| true,
        };
        let pending = pass.pending().unwrap();
        assert_eq!(pending, ids[..2]);
        assert_eq!(pass.run(pending.clone(), 0, |_, _| panic!()), 0);
        assert_eq!(
            pass.run(pending, 2, |id, _| {
                assert!(shared.try_lock().is_ok());
                (id == ids[0]).then(|| vec_at(0)) // interrupted after the first commit
            }),
            1
        );
        assert_eq!(pass.pending().unwrap(), ids[1..2]);
        let late = make(1);
        assert_eq!(
            pass.run(pass.pending().unwrap(), 1, |id, _| {
                shared
                    .try_lock()
                    .unwrap()
                    .as_mut()
                    .unwrap()
                    .delete_record(id, "TEST", "fixture")
                    .unwrap();
                Some(vec_at(0))
            }),
            0
        );
        assert!(pass.pending().unwrap().is_empty());
        let mut v = shared.into_inner().unwrap().unwrap();
        assert!(save_turn_embedding_to_vault(&mut v, &late).is_err());
        v.delete_record(&ids[0], "TEST", "fixture").unwrap();
        assert_eq!(recall_semantic(&root, &v, &vec_at(0), 10, 0.1).len(), 2);
        assert_eq!(tombstone_turn_embeddings_by_turns(&root, &mut v, &ids), 3);
    }

    #[test]
    fn same_id_replacement_relock_and_vault_swap_cancel_inflight_results() {
        let dir = tempfile::tempdir().unwrap();
        let (mut v, root) = test_vault(dir.path());
        let id = fixture_turn(&mut v, 1);
        let session = Session::capture(&v, &root).unwrap();
        let shared = Mutex::new(Some(v));
        let epoch = std::cell::Cell::new(1);
        let pass = Pass {
            vault: &shared,
            session: &session,
            current: &|| epoch.get() == 1,
        };
        assert_eq!(
            pass.run(vec![id.clone()], 1, |id, _| {
                let mut guard = shared.try_lock().unwrap();
                let v = guard.as_mut().unwrap();
                let (meta, bytes) = v.read_record(id).unwrap();
                let mut body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                body["assistant_message"] = "बदला हुआ".into();
                v.write_record(meta, &serde_json::to_vec(&body).unwrap())
                    .unwrap();
                Some(vec_at(1))
            }),
            0
        );
        assert_eq!(
            pass.run(vec![id.clone(), id.clone()], 2, |_, _| {
                let mut guard = shared.try_lock().unwrap();
                let v = guard.as_mut().unwrap();
                v.lock().unwrap();
                epoch.set(2);
                v.unlock(b"synthetic-semantic-memory-pw").unwrap();
                Some(vec_at(1))
            }),
            0
        );
        assert!(pass.pending().is_none());
        let pass = Pass {
            vault: &shared,
            session: &session,
            current: &|| true,
        };
        assert_eq!(pass.pending().unwrap(), vec![id.clone()]);
        let other = tempfile::tempdir().unwrap();
        let (mut replacement, other_root) = test_vault(other.path());
        assert_eq!(
            pass.run(vec![id], 1, |id, _| {
                let mut guard = shared.try_lock().unwrap();
                let (meta, bytes) = guard.as_ref().unwrap().read_record(id).unwrap();
                replacement.write_record(meta, &bytes).unwrap();
                std::mem::swap(guard.as_mut().unwrap(), &mut replacement);
                Some(vec_at(0))
            }),
            0
        );
        assert!(
            load_turn_embeddings(&other_root, shared.lock().unwrap().as_ref().unwrap()).is_empty()
        );
    }

    #[test]
    fn re_embedding_resolves_equal_instants_before_scoring() {
        let dir = tempfile::tempdir().unwrap();
        let (mut v, root) = test_vault(dir.path());
        let id = fixture_turn(&mut v, 1);
        let mut records = [
            Record::new(RecordType::Memory, "TEST", "fixture"),
            Record::new(RecordType::Memory, "TEST", "fixture"),
        ];
        records.sort_by(|a, b| a.record_id.cmp(&b.record_id));
        for (i, mut rec) in records.into_iter().enumerate().rev() {
            rec.created_at = "2025-02-03T00:00:00Z".into();
            let mut e = turn_embedding_new(&id, "thread", vec_at(i));
            e.created_at = ["2025-02-02T01:00:00+01:00", "2025-02-02T00:00:00Z"][i].into();
            v.write_record(rec, &serde_json::to_vec(&e).unwrap())
                .unwrap();
        }
        assert!(recall_semantic(&root, &v, &vec_at(0), 10, 0.1).is_empty());
        assert_eq!(recall_semantic(&root, &v, &vec_at(1), 10, 0.0).len(), 1);
        assert!(
            save_turn_embedding_to_vault(&mut v, &turn_embedding_new(&id, "wrong", vec_at(0)))
                .is_err()
        );
    }

    #[test]
    fn cosine_is_one_for_identical_and_zero_for_orthogonal() {
        assert!((cosine(&vec_at(0), &vec_at(0)) - 1.0).abs() < 1e-6);
        assert!(cosine(&vec_at(0), &vec_at(1)).abs() < 1e-6);
        assert_eq!(cosine(&vec_at(0), &[]), 0.0);
        for x in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(cosine(&[x], &[1.]), 0.);
            assert_eq!(cosine(&[1.], &[x]), 0.);
        }
        assert_eq!(cosine(&[], &vec_at(0)), 0.0);
        // Degenerate zero vector: no invented similarity.
        assert_eq!(cosine(&vec![0.0; EMBED_DIM], &vec_at(2)), 0.0);
    }

    #[test]
    fn embedding_round_trip_survives_envelope_and_recall_skips_foreign_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let id = fixture_turn(&mut vault, 1);
        let record = turn_embedding_new(&id, "thread", vec_at(0));
        save_turn_embedding_to_vault(&mut vault, &record).unwrap();
        // A foreign MEMORY writer (probe found 7 such records live) must not
        // surface as a vector.
        let foreign = Record::new(RecordType::Memory, "DESKTOP", "test");
        let foreign_body = serde_json::json!({"kind": "posting", "schema": 1});
        vault
            .write_record(foreign, &serde_json::to_vec(&foreign_body).unwrap())
            .unwrap();
        let hits = recall_semantic(&root, &vault, &vec_at(0), 5, 0.30);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].turn_record_id, id);
        assert!(hits[0].score > 0.99);
        assert!(rank_checked(&root, &vec_at(0), 5, 0.30, |_| None).is_none());
        let ranked = rank_checked(&root, &vec_at(0), 5, 0.30, |key| {
            Some(read_embedding(&vault, key))
        })
        .unwrap();
        let (version, hit) = &ranked[0];
        assert!(winner_valid(&vault, version, hit, &vec_at(0)));
        assert_eq!(
            tombstone_turn_embeddings_by_turns(&root, &mut vault, &[id]),
            1
        );
        assert!(!winner_valid(&vault, version, hit, &vec_at(0)));
    }

    #[test]
    fn never_compare_incompatible_rows_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let (mut v, root) = test_vault(dir.path());
        let id = fixture_turn(&mut v, 1);
        let foreign_id = fixture_turn(&mut v, 2);
        let original = turn_embedding_new(&id, "thread", vec_at(0));
        save_turn_embedding_to_vault(&mut v, &original).unwrap();
        for i in 0..6 {
            let mut bad = turn_embedding_new(&foreign_id, "thread", vec_at(0));
            match i {
                0 => bad.schema += 1,
                1 => bad.model_id.push('x'),
                2 => bad.dim = 512,
                3 => {
                    bad.dim = 16;
                    bad.embedding.truncate(16)
                }
                4 => bad.embedding.fill(0.0),
                _ => bad.embedding[7] = f32::NAN,
            }
            assert!(save_turn_embedding_to_vault(&mut v, &bad).is_err());
            if i != 5 {
                v.write_record(
                    Record::new(RecordType::Memory, "TEST", "fixture"),
                    &serde_json::to_vec(&bad).unwrap(),
                )
                .unwrap();
            }
        }
        v.lock().unwrap();
        drop(v);
        let mut v = Vault::open(&root).unwrap();
        v.unlock(b"synthetic-semantic-memory-pw").unwrap();
        assert_eq!(load_turn_embeddings(&root, &v).len(), 1);
        assert!(recall_semantic(&root, &v, &[1.0; 16], 4, 0.0).is_empty());
        assert_eq!(
            recall_semantic(&root, &v, &vec_at(0), 4, 0.0)[0].turn_record_id,
            id
        );
    }

    #[test]
    fn dim_mismatch_refuses_the_write() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, _root) = test_vault(dir.path());
        let record = turn_embedding_new("rec-b", "session-1", vec![0.5f32; 16]);
        assert!(save_turn_embedding_to_vault(&mut vault, &record).is_err());
    }
}
