// Persistent conversation memory — the chat history the user asks for:
// every completed turn pair is written to the encrypted vault as a MESSAGE
// record, and a new session recalls the most recent turns so the model
// starts with continuity instead of a blank slate. The vault is the single
// canonical store (no second memory store — directive §13): the same
// records are readable by any vault-aware client on any host, and the
// agent's `search_notes` plane can find them once they carry a chat-turn
// kind tag. Content is encrypted by vault-core before it ever touches the
// drive (AES-256-GCM for new records; legacy XChaCha20-Poly1305 records stay
// readable).

use serde::{Deserialize, Serialize};
use unoone_vault_core::{Record, RecordType, Vault};

use crate::documents;

/// Discriminator inside the decrypted MESSAGE content so recall never
/// mistakes another writer's MESSAGE records for chat turns.
pub const CHAT_TURN_KIND: &str = "chat_turn";
/// Bump when the ChatTurn content shape changes; recall accepts older
/// schemas where the fields still parse.
pub const CHAT_TURN_SCHEMA: u32 = 1;

/// Discriminator inside the decrypted CONVERSATION content so thread listing
/// never mistakes another writer's Conversation records for a chat thread.
pub const CHAT_THREAD_KIND: &str = "chat_thread";
pub const CHAT_THREAD_SCHEMA: u32 = 1;
/// Thread titles are derived from the first user message (capped, on char
/// boundaries); previews are the most recent assistant reply tail.
pub const CHAT_THREAD_TITLE_CAP: usize = 80;
pub const CHAT_THREAD_PREVIEW_CAP: usize = 120;

/// One persisted chat thread, as stored (encrypted) in the vault as a
/// CONVERSATION record. The record's id IS the thread id, and every turn's
/// `session_id` equals it — turn persistence needs no extra linkage field
/// (a ChatTurn schema bump would have been missed by the native personal
/// lane, and `parent_record_id` on Message records is reserved for
/// tombstones: recall filters those children out, which would silently kill
/// the global archive-recall lane). Threads materialize on the first
/// persisted turn — no empty-thread records exist.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatThread {
    pub kind: String,
    pub schema: u32,
    pub id: String,
    pub title: String,
    pub preview: String,
    /// ISO 8601 — thread creation (first turn).
    pub created_at: String,
    /// ISO 8601 — last turn (the list order key).
    pub updated_at: String,
}

impl ChatThread {
    pub fn new(id: &str, title: &str, preview: &str) -> Self {
        let now = chrono::Utc::now().to_rfc3339();
        Self {
            kind: CHAT_THREAD_KIND.to_string(),
            schema: CHAT_THREAD_SCHEMA,
            id: id.to_string(),
            title: title.to_string(),
            preview: preview.to_string(),
            created_at: now.clone(),
            updated_at: now,
        }
    }
}

/// Derive a human thread title from the first user message: collapsed
/// whitespace, capped on a char boundary, honest fallback when empty.
pub fn thread_title_from_user_message(user_message: &str) -> String {
    let collapsed = user_message
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return "New chat".to_string();
    }
    trimmed.chars().take(CHAT_THREAD_TITLE_CAP).collect()
}

/// Cap a preview to its tail (the reply ending matters more than the start).
fn preview_tail(assistant_message: &str) -> String {
    let collapsed = assistant_message
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = collapsed.trim();
    if trimmed.chars().count() <= CHAT_THREAD_PREVIEW_CAP {
        return trimmed.to_string();
    }
    let skip = trimmed.chars().count() - CHAT_THREAD_PREVIEW_CAP;
    trimmed.chars().skip(skip).collect()
}

/// One completed conversation turn, as stored (encrypted) in the vault.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatTurn {
    pub kind: String,
    pub schema: u32,
    pub session_id: String,
    pub user_message: String,
    pub assistant_message: String,
    /// ISO 8601 (RFC 3339) — when the turn completed.
    pub timestamp: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_binding: Option<pai_harness_adapter::personal_execution::Binding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_task_id: Option<String>,
}

impl ChatTurn {
    pub fn new(session_id: &str, user_message: &str, assistant_message: &str) -> Self {
        Self {
            kind: CHAT_TURN_KIND.to_string(),
            schema: CHAT_TURN_SCHEMA,
            session_id: session_id.to_string(),
            user_message: user_message.to_string(),
            assistant_message: assistant_message.to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            personal_binding: None,
            personal_task_id: None,
        }
    }
}

/// The fail-closed plan-gate receipt prefix (the vendor gate's
/// rejection_output writer is the only producer of this shape).
pub const MEMORY_CHANGED: &str = "The saved preferences, knowledge source or Vault changed during this request. The answer was withheld. Check any prior actions before retrying.";
pub const RECEIPT_PREFIX: &str = "PLAN GATE:";

/// A plan-gate receipt is a system VERDICT, never an assistant answer.
/// Archived receipts are retrieved verbatim by the semantic-recall lane and
/// replayed by the model as "prior answers" — live-caught 2026-11-20 as a
/// self-reinforcing playback loop (a probe prompt retrieved six of its own
/// failure receipts, and the model re-emitted the hallucinated plan id
/// named in those receipts instead of following the prompt). The receipt
/// principle is universal: verdicts stay in the live thread; memory never
/// teaches them.
pub fn is_receipt_output(assistant_message: &str) -> bool {
    assistant_message.trim() == MEMORY_CHANGED
        || assistant_message.trim_start().starts_with(RECEIPT_PREFIX)
}

/// Resolve only ordinary turns from this exact thread. No global tail or
/// process-wide answer cache may stand in for a missing conversation.
pub(crate) fn recent_ordinary(vault: &Vault, thread: &str) -> Vec<(String,String)> {
    if thread.trim().is_empty() || thread.len()>128 || !vault.is_unlocked() { return Vec::new(); }
    recall_thread_turns(vault.vault_root(),vault,thread,32)
        .into_iter()
        .filter(|t|t.personal_binding.is_none() && t.personal_task_id.is_none())
        .map(|t|(t.user_message,t.assistant_message)).collect()
}

/// Closed, read-only questions about intentionally stored identity or an
/// earlier user statement. Never use a global conversation tail as evidence.
#[derive(Debug, PartialEq)]
pub(crate) enum SavedQuestion { Name, AboutMe, Topic(String) }

pub(crate) fn saved_question(message: &str) -> Option<SavedQuestion> {
    if message.len() > 320 { return None; }
    let text = message.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let q = text.trim_end_matches(['?', '.', '!', ' ', '।']);
    match q {
        "what is my name" | "what's my name" | "whats my name" | "do you remember my name"
        | "who am i" | "mera naam kya hai" | "मेरा नाम क्या है" => Some(SavedQuestion::Name),
        "what do you remember about me" | "what do you know about me" | "do you remember me"
        | "what do you remember about me or my work" => Some(SavedQuestion::AboutMe),
        _ => {
            let topic = ["what did i tell you about ", "what did i say about ",
                "what did i ask about ", "what did we discuss about ", "what did we say about "]
                .iter().find_map(|p| q.strip_prefix(p))?.trim();
            if topic.chars().count() < 2 || topic.split_whitespace().count() > 10 ||
                !topic.chars().all(|c| c.is_alphanumeric() || matches!(c,' '|'-'|'_')) ||
                topic.split_whitespace().any(|w| matches!(w,"then"|"and"|"send"|"share"|"delete"|"run"|"execute")) {
                return None;
            }
            Some(SavedQuestion::Topic(topic.to_owned()))
        }
    }
}

pub(crate) fn saved_reply(vault: &Vault, thread: &str, question: &SavedQuestion) -> Option<String> {
    if !vault.is_unlocked() || thread.trim().is_empty() || thread.len() > 128 { return None; }
    if let SavedQuestion::Topic(topic) = question {
        let matches = |text: &str| {
            let lower = text.to_lowercase();
            lower.match_indices(topic).any(|(i, word)|
                !lower[..i].chars().next_back().is_some_and(char::is_alphanumeric) &&
                !lower[i+word.len()..].chars().next().is_some_and(char::is_alphanumeric))
        };
        let turns = recent_ordinary(vault,thread);
        let prior = turns.iter().rev().find(|(q,_)| saved_question(q).is_none()
            && crate::continuity::recent_question(q).is_none() && matches(q));
        return Some(match prior {
            Some(turn) => crate::continuity::recent_reply(crate::continuity::Recent::Activity,
                std::slice::from_ref(turn)).replacen("Your last request in this chat was", "The latest matching request in this chat was", 1),
            None => "I found no matching request in the last 32 saved exchanges in this chat.".into(),
        });
    }
    let name = crate::owner_identity::load_owner_identity(vault.vault_root(), vault)
        .filter(|id| !id.name.trim().is_empty() && id.name.chars().count() <= 132
            && id.name.chars().all(|c|c.is_alphabetic() || matches!(c, ' ' | '-' | '\'' | '’')))
        .map(|id| id.name);
    let mut answer = match name {
        Some(name) => format!("Your saved name is {name}."),
        None => "I couldn't verify a saved name in this vault.".into(),
    };
    if *question == SavedQuestion::AboutMe {
        answer.push_str(" I checked your saved name only. Ask what you told me about a specific topic to search this chat.");
    }
    Some(answer)
}

/// Write one turn to the unlocked vault as an encrypted MESSAGE record.
/// Returns the new record id. As part of the same write the turn's thread
/// record (a CONVERSATION record whose id is `session_id`) is created or
/// refreshed — thread management costs no extra API and covers every
/// persistence lane, including the native personal lane which calls this
/// directly. Thread-record maintenance is best-effort: a failed metadata
/// update never fails the turn itself (the turn is the data; the thread
/// record is derived, and the next turn repairs it).
pub fn save_chat_turn_to_vault(vault: &mut Vault, turn: &ChatTurn) -> Result<String, String> {
    // An in-flight completion can arrive after deletion. A tombstone is
    // not a missing first-turn record: refuse before writing any Message.
    if uuid::Uuid::parse_str(&turn.session_id).is_ok() {
        match vault.read_record(&turn.session_id) {
            Ok(_) | Err(unoone_vault_core::VaultError::VaultNotFound(_)) => {}
            Err(e) => return Err(format!("Chat thread is unavailable: {e}")),
        }
    }
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let record = Record::new(RecordType::Message, "DESKTOP", &device_id);
    let record_id = record.record_id.clone();
    let content =
        serde_json::to_vec(turn).map_err(|e| format!("Chat turn encode failed: {}", e))?;
    vault
        .write_record(record, &content)
        .map_err(|e| format!("Write failed: {}", e))?;
    let _ = ensure_thread_record(
        vault,
        &turn.session_id,
        &turn.user_message,
        &turn.assistant_message,
    );
    Ok(record_id)
}

/// Create or refresh the CONVERSATION thread record for a session. The
/// record id is deliberately the session id itself, so turn → thread needs
/// no linkage field. Skips gracefully (not an error) when the session id is
/// not a UUID, and never rewrites a foreign Conversation record's content.
fn ensure_thread_record(
    vault: &mut Vault,
    session_id: &str,
    user_message: &str,
    assistant_message: &str,
) -> Result<(), String> {
    if uuid::Uuid::parse_str(session_id).is_err() {
        // Legacy/non-UUID session namespaces: turns still save and global
        // recall still works; they just cannot carry a live thread record.
        return Ok(());
    }
    let preview = preview_tail(assistant_message);
    match vault.read_record(session_id) {
        Ok((record, plaintext)) => {
            if record.record_type != RecordType::Conversation {
                return Ok(()); // id collision with a foreign record — leave it
            }
            let Ok(mut thread) = serde_json::from_slice::<ChatThread>(&plaintext) else {
                return Ok(()); // foreign Conversation content — leave untouched
            };
            if thread.kind != CHAT_THREAD_KIND {
                return Ok(());
            }
            thread.preview = preview;
            thread.updated_at = chrono::Utc::now().to_rfc3339();
            let content =
                serde_json::to_vec(&thread).map_err(|e| format!("Thread encode failed: {}", e))?;
            // Same-UUID overwrite: write_record re-finalises metadata
            // (content hash + updated_at), the same record file updated.
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Thread update failed: {}", e))?;
            Ok(())
        }
        Err(unoone_vault_core::VaultError::VaultNotFound(_)) => {
            // Missing: materialize the thread from the
            // first turn. The title is derived from THIS message, which is
            // the thread's first persisted turn.
            let mut record = Record::new(RecordType::Conversation, "DESKTOP", &device_id_of());
            record.record_id = session_id.to_string();
            let thread = ChatThread::new(
                session_id,
                &thread_title_from_user_message(user_message),
                &preview,
            );
            let content =
                serde_json::to_vec(&thread).map_err(|e| format!("Thread encode failed: {}", e))?;
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Thread create failed: {}", e))?;
            Ok(())
        }
        Err(e) => Err(format!("Thread unavailable: {e}")),
    }
}

fn device_id_of() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string())
}

/// The decrypted thread list, most-recent-turn first, bounded. Metadata
/// (plaintext envelope) carries record_type + updated_at, so we stop after
/// `limit` eligible threads. Foreign/unparseable Conversation
/// records are skipped, never surfaced.
pub fn list_chat_threads(
    vault_root: &std::path::Path,
    vault: &Vault,
    limit: usize,
) -> Vec<ChatThread> {
    let limit = limit.clamp(1, 200);
    let mut entries = documents::scan_record_metadata(vault_root)
        .into_iter()
        .filter(|entry| {
            !entry.tombstone
                && entry.parent_record_id.is_none()
                && entry.record_type == RecordType::Conversation
        })
        .collect::<Vec<_>>();
    entries.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    let mut threads = Vec::new();
    for entry in entries {
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone {
            continue;
        }
        if let Ok(thread) = serde_json::from_slice::<ChatThread>(&plaintext) {
            if thread.kind == CHAT_THREAD_KIND
                && thread.id == record.record_id
                && record.record_id == entry.record_id
                && record.record_type == RecordType::Conversation
            {
                threads.push(thread);
                if threads.len() == limit {
                    break;
                }
            }
        }
    }
    threads
}

/// The decrypted turns of ONE thread, oldest first — the genuine history
/// for the model context and the visible transcript when a thread is
/// opened. Tombstoned turns stay deleted (no-revive), foreign MESSAGE
/// records and other sessions' turns never surface.
pub fn recall_thread_turns(
    vault_root: &std::path::Path,
    vault: &Vault,
    thread_id: &str,
    limit: usize,
) -> Vec<ChatTurn> {
    recall_matching_turns(vault_root, vault, Some(thread_id), limit)
}

// Thread records may be materialized long after their first message. A
// created_at cutoff or a global tail window silently loses older sessions.
// Walk newest-first, stopping only after filtering the requested count.
fn recall_matching_turns(
    vault_root: &std::path::Path,
    vault: &Vault,
    thread_id: Option<&str>,
    limit: usize,
) -> Vec<ChatTurn> {
    let limit = limit.clamp(1, 500);
    let mut turns: Vec<_> = saved_turns(vault_root, vault, thread_id, None)
        .take(limit)
        .map(|(_, turn)| turn)
        .collect();
    turns.reverse();
    turns
}

// The chat prompt and the Memory browser must use the same validated records.
// A page cursor is an ID in the current, unlocked vault, never a file path.
fn saved_turns<'a>(
    vault_root: &std::path::Path,
    vault: &'a Vault,
    thread_id: Option<&'a str>,
    before: Option<&str>,
) -> impl Iterator<Item = (String, ChatTurn)> + 'a {
    let mut entries = documents::scan_record_metadata(vault_root)
        .into_iter()
        .filter(|entry| {
            !entry.tombstone
                && entry.parent_record_id.is_none()
                && entry.record_type == RecordType::Message
        })
        .collect::<Vec<_>>();
    entries.sort_by_cached_key(|entry| {
        (
            chrono::DateTime::parse_from_rfc3339(&entry.created_at).ok(),
            entry.record_id.clone(),
        )
    });
    if let Some(id) = before {
        // Exclude the previous page, including the cursor. A deleted cursor
        // cannot safely identify the next page. Refresh from the newest turn.
        let end = entries.iter().position(|e| e.record_id == id).unwrap_or(0);
        entries.truncate(end);
    }
    entries.into_iter().rev().filter_map(move |entry| {
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            return None;
        };
        if record.tombstone
            || record.record_id != entry.record_id
            || record.record_type != RecordType::Message
        {
            return None;
        }
        let Ok(turn) = serde_json::from_slice::<ChatTurn>(&plaintext) else {
            return None;
        };
        if turn.kind != CHAT_TURN_KIND
            || turn.schema > CHAT_TURN_SCHEMA
            || thread_id.is_some_and(|id| id != turn.session_id)
            || is_receipt_output(&turn.assistant_message)
        {
            return None;
        }
        Some((entry.record_id, turn))
    })
}

#[derive(Deserialize)]
pub struct BrowseChats {
    query: String,
    before: Option<String>,
}

// Paginate after matching. A recent-tail cutoff must never hide an older
// search result. Keep task bindings and other internal fields out of the UI.
pub fn browse_chats(
    root: &std::path::Path,
    vault: &Vault,
    browse: BrowseChats,
    limit: usize,
) -> serde_json::Value {
    let limit = limit.clamp(1, 50);
    let query = browse.query.trim().to_lowercase();
    let mut matches = saved_turns(root, vault, None, browse.before.as_deref())
        .filter(|(_, turn)| {
            query.is_empty()
                || turn.user_message.to_lowercase().contains(&query)
                || turn.assistant_message.to_lowercase().contains(&query)
        });
    let turns: Vec<_> = matches
        .by_ref()
        .take(limit)
        .map(|(id, t)| serde_json::json!({
            "id": id,
            "session_id": t.session_id,
            "timestamp": t.timestamp,
            "user_message": t.user_message,
            "assistant_message": t.assistant_message,
        }))
        .collect();
    let more = matches.next().is_some();
    serde_json::json!({ "turns": turns, "more": more })
}

/// Retire the thread last, so a failed turn deletion remains retryable.
/// The IPC count is messages only, never derived records.
pub fn delete_chat_thread(
    vault_root: &std::path::Path,
    vault: &mut Vault,
    thread_id: &str,
) -> Result<u32, String> {
    let (thread_record, thread_plaintext) = vault
        .read_record(thread_id)
        .map_err(|e| format!("Thread record unreadable: {}", e))?;
    if thread_record.tombstone || thread_record.record_type != RecordType::Conversation {
        return Err("Record id is not a live chat thread".to_string());
    }
    let thread = serde_json::from_slice::<ChatThread>(&thread_plaintext)
        .map_err(|_| "Record id is not a chat thread".to_string())?;
    if thread.kind != CHAT_THREAD_KIND
        || thread.id != thread_id
        || thread_record.record_id != thread_id
    {
        return Err("Record id is not a chat thread".to_string());
    }
    if vault_root != vault.vault_root() {
        return Err("Chat thread vault changed".into());
    }
    let mut turn_ids = Vec::new();
    let mut identity_ids = Vec::new();
    let mut embedding_sources = Vec::new();
    for entry in documents::scan_record_metadata(vault_root) {
        if entry.tombstone || !matches!(entry.record_type, RecordType::Message | RecordType::Memory)
        {
            continue;
        }
        let (record, bytes) = vault
            .read_record(&entry.record_id)
            .map_err(|e| format!("Thread deletion could not verify a record: {e}"))?;
        if record.record_id != entry.record_id || record.record_type != entry.record_type {
            return Err("Thread deletion found a mismatched record".into());
        }
        match record.record_type {
            RecordType::Message => {
                if let Ok(turn) = serde_json::from_slice::<ChatTurn>(&bytes) {
                    if turn.kind == CHAT_TURN_KIND && turn.session_id == thread_id {
                        turn_ids.push(entry.record_id);
                    }
                }
            }
            RecordType::Memory => {
                if let Ok(identity) =
                    serde_json::from_slice::<crate::owner_identity::OwnerIdentity>(&bytes)
                {
                    if identity.kind == crate::owner_identity::OWNER_IDENTITY_KIND
                        && identity.source_session_id == thread_id
                    {
                        identity_ids.push(entry.record_id);
                    }
                } else if let Ok(vector) =
                    serde_json::from_slice::<crate::semantic_memory::TurnEmbedding>(&bytes)
                {
                    if vector.kind == crate::semantic_memory::TURN_EMBEDDING_KIND {
                        embedding_sources.push(vector.turn_record_id);
                    }
                }
            }
            _ => {}
        }
    }
    let targets: std::collections::HashSet<_> = turn_ids.iter().map(String::as_str).collect();
    let expected = embedding_sources
        .iter()
        .filter(|id| targets.contains(id.as_str()))
        .count();
    let removed =
        crate::semantic_memory::tombstone_turn_embeddings_by_turns(vault_root, vault, &turn_ids);
    if removed as usize != expected {
        return Err("Thread embedding cleanup incomplete; retry deletion".into());
    }
    for id in identity_ids.iter().chain(&turn_ids) {
        vault
            .delete_record(id, "DESKTOP", "chat-threads")
            .map_err(|e| format!("Thread content delete failed: {e}"))?;
    }
    vault
        .delete_record(thread_id, "DESKTOP", "chat-threads")
        .map_err(|e| format!("Thread delete failed: {e}"))?;
    Ok(turn_ids.len() as u32)
}

/// The decrypted, ordered tail of the conversation memory: the most recent
/// `limit` chat turns, oldest first (ready to splice into the UI/model
/// history). Skips tombstones (deletions stick) and any MESSAGE record that
/// is not a parseable chat turn — other MESSAGE writers must not surface in
/// the chat. Unreadable content is skipped, never invented.
pub fn recall_chat_turns(
    vault_root: &std::path::Path,
    vault: &Vault,
    limit: usize,
) -> Vec<ChatTurn> {
    recall_matching_turns(vault_root, vault, None, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_saved_turns_filters_before_paging_and_preserves_recall_order() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let thread = uuid::Uuid::new_v4().to_string();
        let mut save = |question: &str, answer: &str| {
            let turn = ChatTurn::new(&thread, question, answer);
            let id = save_chat_turn_to_vault(&mut vault, &turn).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
            id
        };
        let old = save("Earlier question", "दिल्ली forecast");
        save("unrelated", "different reply");
        let new = save("Forecast for tomorrow", "rain");
        save("system receipt", "PLAN GATE: forecast");
        let read = |q: &str, before: Option<String>| {
            browse_chats(&root, &vault, BrowseChats { query: q.to_string(), before }, 1)
        };
        let recent = read("", None);
        assert_eq!(recent["turns"][0]["id"], new);
        assert!(recent["turns"][0].get("personal_binding").is_none());
        assert_eq!(recent["turns"][0]["session_id"], thread);
        let first = read("  FORECAST ", None);
        assert_eq!(first["more"], true);
        assert_eq!(first["turns"][0]["id"], new);
        let older = read("forecast", Some(new));
        assert_eq!(older["turns"][0]["id"], old);
        assert_eq!(older["more"], false);
        assert_eq!(read("दिल्ली", None)["turns"][0]["id"], old);
        assert_eq!(read("absent", None)["turns"], serde_json::json!([]));
        assert_eq!(read("", Some("gone".into()))["turns"], serde_json::json!([]));
        let history = recall_chat_turns(&root, &vault, 2);
        assert_eq!(history[0].user_message, "unrelated");
        assert_eq!(history[1].user_message, "Forecast for tomorrow");
        delete_chat_thread(&root, &mut vault, &thread).unwrap();
        assert_eq!(browse_chats(&root, &vault, BrowseChats { query: String::new(), before: None }, 25)["turns"], serde_json::json!([]));
    }

    fn test_vault(dir_path: &std::path::Path) -> (Vault, std::path::PathBuf) {
        let vault_root = dir_path.join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-chat-memory-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-chat-memory-pw").unwrap();
        (vault, vault_root)
    }

    #[test]
    fn recent_history_survives_reopen_without_crossing_threads() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let a=uuid(91);
        let b=uuid(92);
        save_chat_turn_to_vault(&mut vault,&ChatTurn::new(&a,"sample request","orange kite")).unwrap();
        save_chat_turn_to_vault(&mut vault,&ChatTurn::new(&b,"other thread","private violet")).unwrap();
        let mut personal = ChatTurn::new(&a,"private work","personal answer");
        personal.personal_task_id=Some(uuid(93));
        save_chat_turn_to_vault(&mut vault,&personal).unwrap();
        drop(vault);
        let mut vault=Vault::open(&root).unwrap();
        assert!(recent_ordinary(&vault,&a).is_empty());
        vault.unlock(b"synthetic-chat-memory-pw").unwrap();
        assert_eq!(recent_ordinary(&vault,&a),vec![("sample request".into(),"orange kite".into())]);
        assert_eq!(recent_ordinary(&vault,&b).len(),1);
        assert!(recent_ordinary(&vault,&uuid(94)).is_empty());
        assert!(recent_ordinary(&vault,"").is_empty());
    }

    #[test]
    fn recall_filters_before_limit_across_busy_threads_and_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let id = uuid(41);
        save_chat_turn_to_vault(&mut vault, &ChatTurn::new(&id, "earlier", "relevant")).unwrap();
        for _ in 0..31 {
            save_chat_turn_to_vault(
                &mut vault,
                &ChatTurn::new("other", "noise", "PLAN GATE: rejected"),
            )
            .unwrap();
        }
        let foreign = Record::new(RecordType::Conversation, "DESKTOP", "other");
        vault.write_record(foreign, b"{}").unwrap();
        assert_eq!(list_chat_threads(&root, &vault, 1)[0].id, id);
        assert_eq!(
            recall_thread_turns(&root, &vault, &id, 1)[0].user_message,
            "earlier"
        );
        assert_eq!(
            recall_chat_turns(&root, &vault, 1)[0].user_message,
            "earlier"
        );
    }

    #[test]
    fn delayed_thread_metadata_cannot_hide_turns_or_revive_deleted_knowledge() {
        use crate::{owner_identity, semantic_memory};
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let id = uuid(42);
        let turn = ChatTurn::new(&id, "call me Mira", "Hello");
        let message = save_chat_turn_to_vault(&mut vault, &turn).unwrap();
        assert!(owner_identity::capture_turn_identity(
            &mut vault,
            &message,
            &turn.user_message,
            &id,
            &turn.timestamp,
            &|| true
        ));
        let embedding = semantic_memory::turn_embedding_new(
            &message,
            &id,
            vec![1.0; semantic_memory::EMBED_DIM],
        );
        let vector = semantic_memory::save_turn_embedding_to_vault(&mut vault, &embedding).unwrap();
        let (record, bytes) = vault.read_record(&id).unwrap();
        let mut metadata: ChatThread = serde_json::from_slice(&bytes).unwrap();
        metadata.created_at = "2099-01-01T00:00:00Z".into();
        vault
            .write_record(record, &serde_json::to_vec(&metadata).unwrap())
            .unwrap();
        assert_eq!(recall_thread_turns(&root, &vault, &id, 1).len(), 1);
        assert_eq!(delete_chat_thread(&root, &mut vault, &id).unwrap(), 1);
        assert!(vault.read_record(&vector).is_err());
        assert!(vault.read_record(&message).is_err());
        assert!(owner_identity::load_owner_identity(&root, &vault).is_none());
        assert!(save_chat_turn_to_vault(&mut vault, &turn).is_err());
        assert!(recall_chat_turns(&root, &vault, 1).is_empty());
        assert!(list_chat_threads(&root, &vault, 1).is_empty());
    }

    #[test]
    fn save_and_recall_round_trip_keeps_oldest_first_order() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        for index in 0..4 {
            let turn = ChatTurn::new(
                &format!("session-{index}"),
                &format!("question {index}"),
                &format!("answer {index}"),
            );
            save_chat_turn_to_vault(&mut vault, &turn).unwrap();
            // Distinct created_at timestamps keep the order deterministic
            // when the clock resolution collapses writes into one instant.
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let recalled = recall_chat_turns(&root, &vault, 10);
        assert_eq!(recalled.len(), 4);
        for (index, turn) in recalled.iter().enumerate() {
            assert_eq!(turn.user_message, format!("question {index}"));
            assert_eq!(turn.assistant_message, format!("answer {index}"));
            assert_eq!(turn.kind, CHAT_TURN_KIND);
        }
        // The limit keeps only the tail, oldest first.
        let tail = recall_chat_turns(&root, &vault, 2);
        assert_eq!(
            tail.iter()
                .map(|turn| turn.user_message.as_str())
                .collect::<Vec<_>>(),
            vec!["question 2", "question 3"]
        );
    }

    #[test]
    fn recall_skips_tombstones_and_foreign_message_records() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let keep = ChatTurn::new("s1", "keep me", "kept");
        let keep_id = save_chat_turn_to_vault(&mut vault, &keep).unwrap();
        // A MESSAGE record from some other writer — must not surface as chat.
        let foreign = Record::new(RecordType::Message, "DESKTOP", "other");
        let foreign_id = foreign.record_id.clone();
        vault
            .write_record(foreign, br#"{"kind":"not_a_chat_turn"}"#)
            .unwrap();
        // A chat turn the user deleted — deletion sticks on every host.
        let deleted = ChatTurn::new("s1", "delete me", "deleted");
        let deleted_id = save_chat_turn_to_vault(&mut vault, &deleted).unwrap();
        vault
            .delete_record(&deleted_id, "DESKTOP", "chat-memory-test")
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let extra = ChatTurn::new("s2", "after delete", "still here");
        let extra_id = save_chat_turn_to_vault(&mut vault, &extra).unwrap();

        let recalled = recall_chat_turns(&root, &vault, 10);
        assert_eq!(recalled.len(), 2);
        assert_eq!(recalled[0].user_message, "keep me");
        assert_eq!(recalled[1].user_message, "after delete");
        // The ids came back from real vault writes.
        assert!(!keep_id.is_empty() && !extra_id.is_empty() && !foreign_id.is_empty());
    }

    // --- Chat threads ------------------------------------------------------

    fn uuid(n: u64) -> String {
        format!("a1b2c3d4-e5f6-4a7b-8c9d-{:012}", n)
    }

    #[test]
    fn first_turn_creates_thread_with_derived_title_second_updates_preview_and_order() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let thread_a = uuid(1);
        let thread_b = uuid(2);
        // First turn of thread A creates the thread, title from the user message.
        save_chat_turn_to_vault(
            &mut vault,
            &ChatTurn::new(&thread_a, "first turn message", "answer a1"),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        // Then a second A turn (preview updates) and later a B turn (order flips).
        save_chat_turn_to_vault(
            &mut vault,
            &ChatTurn::new(
                &thread_a,
                "second turn message",
                "answer a2 which is the latest reply",
            ),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        save_chat_turn_to_vault(
            &mut vault,
            &ChatTurn::new(&thread_b, "budget planning asks", "answer b1"),
        )
        .unwrap();

        let threads = list_chat_threads(&root, &vault, 50);
        assert_eq!(threads.len(), 2);
        assert_eq!(
            threads[0].id, thread_b,
            "most recently updated thread first"
        );
        assert_eq!(threads[1].id, thread_a);
        assert_eq!(
            threads[1].title,
            thread_title_from_user_message("first turn message"),
            "title derives from the FIRST turn"
        );
        assert_eq!(threads[1].title, "first turn message");
        assert!(
            threads[1].preview.ends_with("latest reply"),
            "preview tracks the latest assistant reply"
        );
        assert_eq!(threads[0].title, "budget planning asks");
    }

    #[test]
    fn recall_thread_returns_only_that_sessions_turns_oldest_first() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let thread_a = uuid(3);
        let thread_b = uuid(4);
        for (session, q, a) in [
            (&thread_a, "a1", "r1"),
            (&thread_b, "b1", "rb1"),
            (&thread_a, "a2", "r2"),
            (&thread_a, "a3", "r3"),
        ] {
            save_chat_turn_to_vault(&mut vault, &ChatTurn::new(session, q, a)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let turns = recall_thread_turns(&root, &vault, &thread_a, 200);
        assert_eq!(
            turns
                .iter()
                .map(|t| t.user_message.as_str())
                .collect::<Vec<_>>(),
            vec!["a1", "a2", "a3"],
            "only the open thread's turns, oldest first"
        );
        // The limit keeps the newest tail, oldest first.
        let tail = recall_thread_turns(&root, &vault, &thread_a, 2);
        assert_eq!(
            tail.iter()
                .map(|t| t.user_message.as_str())
                .collect::<Vec<_>>(),
            vec!["a2", "a3"]
        );
    }

    #[test]
    fn delete_thread_tombstones_conversation_and_its_turns() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let thread_a = uuid(5);
        let thread_b = uuid(6);
        for (session, q, a) in [
            (&thread_a, "keep-a1", "r1"),
            (&thread_b, "keep-b", "rb"),
            (&thread_a, "delete-a2", "r2"),
        ] {
            save_chat_turn_to_vault(&mut vault, &ChatTurn::new(session, q, a)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let deleted_turns = delete_chat_thread(&root, &mut vault, &thread_a).unwrap();
        assert_eq!(deleted_turns, 2);
        // The thread record is gone for good (tombstoned file refuses reads).
        assert!(vault.read_record(&thread_a).is_err());
        assert!(list_chat_threads(&root, &vault, 50)
            .iter()
            .all(|t| t.id != thread_a));
        assert!(recall_thread_turns(&root, &vault, &thread_a, 200).is_empty());
        // Tombstoned turns stay excluded from the global lane too.
        let global = recall_chat_turns(&root, &vault, 50);
        assert!(!global.iter().any(|t| t.session_id == thread_a));
        assert_eq!(
            global.iter().filter(|t| t.session_id == thread_b).count(),
            1
        );
        // The other thread is untouched.
        assert!(vault.read_record(&thread_b).is_ok());
    }

    #[test]
    fn threaded_turns_still_surface_in_the_global_recall() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let thread_a = uuid(7);
        save_chat_turn_to_vault(
            &mut vault,
            &ChatTurn::new(&thread_a, "global q", "global a"),
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        // The guard: turns linked to threads MUST keep surfacing in the
        // session-start memory lane (threads never hide from global recall).
        let global = recall_chat_turns(&root, &vault, 10);
        assert_eq!(global.len(), 1);
        assert_eq!(global[0].user_message, "global q");
        assert_eq!(global[0].session_id, thread_a);
    }

    #[test]
    fn receipts_never_surface_in_any_memory_recall_lane() {
        // Archive-cure 2026-11-20 (live-caught playback loop): a fail-closed
        // plan-gate receipt is a verdict, not an answer. Archived receipts
        // (legacy vault data included) must never surface in the recency
        // lane, the thread-continuation lane, or the semantic lane's turn
        // resolution — every lane that rides model context.
        assert!(is_receipt_output(
            "PLAN GATE: the run ended without executing anything. plan \
\"plan-alexandr-002\" rejected: tools_exist_in_registry"
        ));
        assert!(is_receipt_output(
            "  \n PLAN GATE: the run ended without executing anything. \
owner approval was not granted: the owner denied this plan"
        ));
        assert!(!is_receipt_output(
            "Done: appended to solar-guide.md (84 words)."
        ));
        assert!(!is_receipt_output(
            "The PLAN GATE: discussion in prose starts mid-text and is a \
normal answer."
        ));
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let receipt = "PLAN GATE: the run ended without executing anything. \
plan.kind must be a string The approved plan-validation receipt is the honest \
result: no step was dispatched.";
        save_chat_turn_to_vault(&mut vault, &ChatTurn::new("s-rc", "probe", receipt)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        save_chat_turn_to_vault(&mut vault, &ChatTurn::new("s-rc", "probe", "a real answer"))
            .unwrap();
        // Recency lane: the receipt is filtered, the real answer stays.
        let recalled = recall_chat_turns(&root, &vault, 10);
        assert_eq!(recalled.len(), 1);
        assert_eq!(recalled[0].assistant_message, "a real answer");
        // Thread lane: identical verdict.
        assert_eq!(recall_thread_turns(&root, &vault, "s-rc", 10).len(), 1);
    }

    #[test]
    fn non_uuid_session_and_foreign_conversation_records_are_handled_gracefully() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        // Non-UUID legacy session namespace: turn saves fine, no thread record.
        save_chat_turn_to_vault(
            &mut vault,
            &ChatTurn::new("legacy-session-x", "legacy q", "legacy a"),
        )
        .unwrap();
        assert_eq!(list_chat_threads(&root, &vault, 50).len(), 0);
        assert_eq!(recall_chat_turns(&root, &vault, 10).len(), 1);
        // A foreign Conversation record (not our kind) is skipped, not broken.
        let foreign = Record::new(RecordType::Conversation, "DESKTOP", "other");
        let foreign_id = foreign.record_id.clone();
        vault
            .write_record(foreign, br#"{"note":"not a chat thread"}"#)
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let threads = list_chat_threads(&root, &vault, 50);
        assert_eq!(threads.len(), 0);
        let (read_back, plaintext) = vault.read_record(&foreign_id).unwrap();
        assert_eq!(read_back.record_type, RecordType::Conversation);
        assert!(String::from_utf8_lossy(&plaintext).contains("not a chat thread"));
    }
}
