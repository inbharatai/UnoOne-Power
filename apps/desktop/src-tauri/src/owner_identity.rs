#![allow(dead_code)]
// Owner identity — the identity-fact lane (2026-10-31, owner directive while
// reviewing the memory-accuracy legs: the tool must remember the user's name
// whenever they share it). Universal and model-agnostic by construction:
// capture is a DETERMINISTIC extractor over the user's own words (no model
// call anywhere in the lane), the fact lives in the SAME encrypted vault as
// a MEMORY record with a kind tag (the TurnEmbedding/ChatTurn convention), and
// recall is prompt assembly that runs before any model sees the turn, so
// every chat model — past or future — inherits it. Absence degrades to
// today's honest behavior (nothing stored → say nothing is stored); capture
// or read failures never block a turn.

use serde::{Deserialize, Serialize};
use unoone_vault_core::{Record, RecordType, Vault};

/// Discriminator inside decrypted MEMORY content — recall must never treat
/// another writer's Memory records (knowledge-catalog postings, turn
/// embeddings) as the identity.
pub const OWNER_IDENTITY_KIND: &str = "owner_identity";
/// Bump when the OwnerIdentity shape changes; recall accepts older schemas
/// whose fields still parse.
pub const OWNER_IDENTITY_SCHEMA: u32 = 1;

/// The one current identity fact, as stored (encrypted) in the vault. A
/// restatement with a different name wins (newest `updated_at`); older
/// records stay in the vault as history but only the newest is ever loaded.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerIdentity {
    pub kind: String,
    pub schema: u32,
    pub name: String,
    /// The chat turn (Message record id) this fact was extracted from.
    pub source_record_id: String,
    pub source_session_id: String,
    /// ISO 8601 — when the identity was stated/computed.
    pub updated_at: String,
}

/// Extract a self-declared name from one user message. Tight, list-free
/// shapes only — a false capture is a wrong fact about a real person and is
/// worse than a miss:
///   A. "my name is X" / "my name's X" — explicit declarations, any case.
///   B. "call me X" — X must START uppercase (a proper name; "call me
///      later" is a schedule request, "call me by your name" is not a
///      declaration) — case is the universal gate, no stopword list.
///   C. "i am X" / "i'm X" — same proper-name gate, and after the tail is
///      cut it must be 1–2 words max ("i am Alexandr" captures, "i am tired"
///      and "i am not Priya" never do).
/// The tail is cut at the first sentence boundary and validated: each word
/// alphabetic (hyphen/apostrophe allowed inside), ≤ 4 words, ≤ 32 chars per
/// word. Returns the name as the user typed it.
pub fn extract_identity_name(user_message: &str) -> Option<String> {
    let lower = user_message.to_ascii_lowercase();
    // to_ascii_lowercase is 1:1 per char, so lowercase offsets index the
    // original — original case is recoverable for the proper-name gates.
    const SHAPES: [(&str, bool); 5] = [
        ("my name is ", false),
        ("my name's ", false),
        ("call me ", true),
        ("i am ", true),
        ("i'm ", true),
    ];
    for (needle, proper_only) in SHAPES {
        let mut start = 0usize;
        while let Some(pos) = lower[start..].find(needle) {
            let at = start + pos;
            let tail_start = at + needle.len();
            let tail = &lower[tail_start..];
            // Instructions about names and quoted examples do not identify
            // the speaker. Do not let them replace the saved owner name.
            let intro = lower[..at].trim_end();
            let words = intro.split(|c: char| !c.is_alphabetic() && c != '\'' && c != '’')
                .rev().filter(|s| !s.is_empty()).take(6);
            let non_assertion = words.into_iter().any(|word| matches!(word,
                "not" | "never" | "dont" | "don't" | "don’t" | "stop" | "avoid" |
                "example" | "sample" | "translate" | "pretend" | "quote" | "quoted"));
            if (at > 0 && lower[..at].ends_with(char::is_alphanumeric))
                || intro.ends_with(['"', '“', '‘', '`'])
                || non_assertion || tail.starts_with("not ") || tail.starts_with("never ") {
                start = tail_start;
                continue;
            }
            // The name itself is sliced from the ORIGINAL at the same
            // offset (to_ascii_lowercase is 1:1), so stored case is the
            // user's own.
            if let Some(name) = clean_name_tail(&user_message[tail_start..]) {
                if proper_only && !tail_is_proper_name(user_message, tail_start) {
                    start = tail_start;
                    continue;
                }
                return Some(name);
            }
            start = tail_start;
        }
    }
    None
}

/// Cut a shape tail at the first sentence boundary and validate it as a
/// plausible name (never a question rest, never a fragment).
fn clean_name_tail(tail: &str) -> Option<String> {
    let cut = tail
        .find(['.', ',', '?', '!', '\n', '\r', ';', ':'])
        .unwrap_or(tail.len());
    let raw = tail[..cut].trim();
    if raw.is_empty() {
        return None;
    }
    let words: Vec<&str> = raw.split_whitespace().collect();
    if words.is_empty() || words.len() > 4 {
        return None;
    }
    for word in &words {
        if (*word).len() > 32 {
            return None;
        }
        let mut chars = word.chars();
        let first = chars.next()?;
        if !first.is_alphabetic() {
            return None;
        }
        for ch in chars {
            if !ch.is_alphabetic() && ch != '-' && ch != '\'' {
                return None;
            }
        }
    }
    Some(raw.to_string())
}

/// Shape-C gate: the words after "i am"/"i'm"/"call me" begin with an
/// uppercase letter in the ORIGINAL text.
fn tail_is_proper_name(original: &str, tail_start: usize) -> bool {
    let Some(after) = original.get(tail_start..) else {
        return false;
    };
    matches!(after.trim_start_matches(' ').chars().next(), Some(c) if c.is_uppercase())
}

/// Write the identity to the unlocked vault as an encrypted MEMORY record
/// (kind tag discriminates it from every other Memory writer). Returns the
/// new record id.
pub fn save_owner_identity(vault: &mut Vault, identity: &OwnerIdentity) -> Result<String, String> {
    write_identity(vault, identity, &|| true)
}

fn write_identity(
    vault: &mut Vault,
    identity: &OwnerIdentity,
    current: &dyn Fn() -> bool,
) -> Result<String, String> {
    if identity.name.trim().is_empty() {
        return Err("Identity name is empty — refusing the write".to_string());
    }
    let device_id = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string());
    let rec = Record::new(RecordType::Memory, "DESKTOP", &device_id);
    let record_id = rec.record_id.clone();
    let content =
        serde_json::to_vec(identity).map_err(|e| format!("Identity encode failed: {}", e))?;
    if !current() {
        return Err("Identity session expired".into());
    }
    vault
        .write_record(rec, &content)
        .map_err(|e| format!("Identity write failed: {}", e))?;
    Ok(record_id)
}

/// Load the current identity from the vault — the NEWEST owner_identity
/// record by updated_at wins; foreign kinds, future schemas and tombstones
/// are skipped. None when the vault holds no usable identity yet.
pub fn load_owner_identity(vault_root: &std::path::Path, vault: &Vault) -> Option<OwnerIdentity> {
    load_current_identity(vault_root, vault, &|| true)
}

fn load_current_identity(
    vault_root: &std::path::Path,
    vault: &Vault,
    current: &dyn Fn() -> bool,
) -> Option<OwnerIdentity> {
    bound_identity(vault_root, vault, current).map(|(_, identity)| identity)
}
// A real chat-derived fact is only usable while the message still attests
// to it. Legacy non-UUID provenance predates vault message linkage.
fn live_identity_source(
    vault: &Vault,
    identity: &OwnerIdentity,
    current: &dyn Fn() -> bool,
) -> bool {
    if uuid::Uuid::parse_str(&identity.source_record_id).is_err() {
        return true;
    }
    let Ok((record, bytes)) = vault.read_record(&identity.source_record_id) else {
        return false;
    };
    if record.record_type != RecordType::Message
        || record.record_id != identity.source_record_id
        || record.tombstone
        || record.parent_record_id.is_some()
    {
        return false;
    }
    let Ok(turn) = serde_json::from_slice::<crate::chat_memory::ChatTurn>(&bytes) else {
        return false;
    };
    if turn.kind != crate::chat_memory::CHAT_TURN_KIND
        || turn.session_id != identity.source_session_id
        || turn.schema > crate::chat_memory::CHAT_TURN_SCHEMA
        || crate::chat_memory::is_receipt_output(&turn.assistant_message)
    {
        return false;
    }
    if let Some(name) = extract_identity_name(&turn.user_message) {
        return name.eq_ignore_ascii_case(&identity.name);
    }
    // Backfill needed three independent echoes. Deleting even a non-anchor
    // message can revoke that corroboration; do not trust the survivor alone.
    if !assistant_name(&turn.assistant_message)
        .is_some_and(|name| name.eq_ignore_ascii_case(&identity.name))
    {
        return false;
    }
    let mut seen = std::collections::HashSet::from([identity.source_record_id.clone()]);
    for entry in crate::documents::scan_record_metadata(vault.vault_root()) {
        if !current() {
            return false;
        }
        if entry.tombstone
            || entry.record_type != RecordType::Message
            || seen.contains(&entry.record_id)
        {
            continue;
        }
        let Ok((record, bytes)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.record_type != RecordType::Message
            || record.record_id != entry.record_id
            || record.parent_record_id.is_some()
        {
            continue;
        }
        let Ok(turn) = serde_json::from_slice::<crate::chat_memory::ChatTurn>(&bytes) else {
            continue;
        };
        if turn.kind == crate::chat_memory::CHAT_TURN_KIND
            && turn.schema <= crate::chat_memory::CHAT_TURN_SCHEMA
            && !crate::chat_memory::is_receipt_output(&turn.assistant_message)
            && assistant_name(&turn.assistant_message)
                .is_some_and(|name| name.eq_ignore_ascii_case(&identity.name))
        {
            seen.insert(entry.record_id);
            if seen.len() == 3 {
                return true;
            }
        }
    }
    false
}

fn bound_identity(
    vault_root: &std::path::Path,
    vault: &Vault,
    current: &dyn Fn() -> bool,
) -> Option<(Record, OwnerIdentity)> {
    let mut best: Option<(Record, OwnerIdentity)> = None;
    for entry in crate::documents::scan_record_metadata(vault_root) {
        if !current() {
            return None;
        }
        if entry.tombstone || entry.record_type != RecordType::Memory {
            continue;
        }
        let Ok((record, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        if record.tombstone
            || record.record_type != RecordType::Memory
            || record.record_id != entry.record_id
        {
            continue;
        }
        let Ok(identity) = serde_json::from_slice::<OwnerIdentity>(&plaintext) else {
            continue;
        };
        if identity.kind != OWNER_IDENTITY_KIND
            || identity.schema > OWNER_IDENTITY_SCHEMA
            || identity.name.trim().is_empty()
        {
            continue;
        }
        let Ok(time) = chrono::DateTime::parse_from_rfc3339(&identity.updated_at) else {
            continue;
        };
        let newer = match &best {
            Some((_, existing)) => chrono::DateTime::parse_from_rfc3339(&existing.updated_at)
                .is_ok_and(|old| time > old),
            None => true,
        };
        if newer && live_identity_source(vault, &identity, current) {
            best = Some((record, identity));
        }
    }
    best
}

/// Caller holds the original authority and has revalidated the live source.
/// Use statement time: a slower inference must not overwrite a newer name.
pub(crate) fn capture_turn_identity(
    vault: &mut Vault,
    id: &str,
    user: &str,
    session: &str,
    timestamp: &str,
    current: &dyn Fn() -> bool,
) -> bool {
    let Some(name) = extract_identity_name(user) else {
        return false;
    };
    capture(vault, id, name, session, timestamp, false, current)
}

pub(crate) fn backfill_echo(
    vault: &mut Vault,
    id: &str,
    name: String,
    session: &str,
    timestamp: &str,
    current: &dyn Fn() -> bool,
) -> bool {
    capture(vault, id, name, session, timestamp, true, current)
}

fn capture(
    vault: &mut Vault,
    id: &str,
    name: String,
    session: &str,
    timestamp: &str,
    echo: bool,
    current: &dyn Fn() -> bool,
) -> bool {
    let Ok(stated) = chrono::DateTime::parse_from_rfc3339(timestamp) else {
        return false;
    };
    if !current() {
        return false;
    }
    let prior = bound_identity(vault.vault_root(), vault, current);
    if let Some((_, existing)) = prior.as_ref() {
        if echo
            || chrono::DateTime::parse_from_rfc3339(&existing.updated_at).is_ok_and(|t| t >= stated)
        {
            return false;
        }
    }
    let identity = OwnerIdentity {
        kind: OWNER_IDENTITY_KIND.to_owned(),
        schema: OWNER_IDENTITY_SCHEMA,
        name,
        source_record_id: id.to_owned(),
        source_session_id: session.to_owned(),
        updated_at: timestamp.to_owned(),
    };
    // A repeated name is still a new statement. Advance the provenance
    // watermark in the same envelope. A slow older worker must not win.
    if let Some((record, prior)) =
        prior.filter(|(_, old)| old.name.eq_ignore_ascii_case(&identity.name))
    {
        let _ = prior;
        if let Ok(bytes) = serde_json::to_vec(&identity) {
            if current() {
                let _ = vault.write_record(record, &bytes);
            }
        }
        return false; // the identity value did not change
    }
    write_identity(vault, &identity, current).is_ok()
}

/// Backfill-only; the sweep requires three distinct matching live messages.
pub(crate) fn assistant_name(message: &str) -> Option<String> {
    let lower = message.to_ascii_lowercase();
    for needle in ["you are ", "you're "] {
        let Some(idx) = lower.find(needle) else {
            continue;
        };
        let start = idx + needle.len();
        if lower[start..].starts_with("not ") || lower[start..].starts_with("never ") {
            continue;
        }
        let Some(name) = clean_name_tail(&message[start..]) else {
            continue;
        };
        if name.split_whitespace().count() <= 2 && tail_is_proper_name(message, start) {
            return Some(name);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_rejects_replaced_or_deleted_message_source() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("UNOONE");
        Vault::create(&root, b"synthetic-owner-identity-pw").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"synthetic-owner-identity-pw").unwrap();
        let mut turn = crate::chat_memory::ChatTurn::new("s", "call me Mira", "Hello");
        let id = crate::chat_memory::save_chat_turn_to_vault(&mut vault, &turn).unwrap();
        assert!(capture_turn_identity(
            &mut vault,
            &id,
            &turn.user_message,
            "s",
            &turn.timestamp,
            &|| true
        ));
        assert_eq!(load_owner_identity(&root, &vault).unwrap().name, "Mira");
        let (record, original) = vault.read_record(&id).unwrap();
        turn.user_message = "A different statement".into();
        vault
            .write_record(record.clone(), &serde_json::to_vec(&turn).unwrap())
            .unwrap();
        assert!(load_owner_identity(&root, &vault).is_none());
        vault.write_record(record, &original).unwrap();
        assert!(load_owner_identity(&root, &vault).is_some());
        vault.delete_record(&id, "DESKTOP", "test").unwrap();
        assert!(load_owner_identity(&root, &vault).is_none());
    }

    #[test]
    fn negation_and_sample_text_do_not_set_the_owner_name() {
        for msg in ["Please do not call me Sunny.", "don't ever call me Sunny",
                    "Example: My name is Sample.", "Translate: my name is Sunny",
                    "They recall me Sunny", "She wrote \"my name is Annie.\""] {
            assert_eq!(extract_identity_name(msg), None, "{msg}");
        }
        assert_eq!(extract_identity_name("Please call me Sunny").as_deref(), Some("Sunny"));
    }

    #[test]
    fn my_name_is_shape_captures_any_case_with_punctuation() {
        assert_eq!(
            extract_identity_name("my name is Alexandr.").as_deref(),
            Some("Alexandr")
        );
        assert_eq!(
            extract_identity_name("Hi, my name is aditya rao").as_deref(),
            Some("aditya rao")
        );
        assert_eq!(
            extract_identity_name("my name is Riya!").as_deref(),
            Some("Riya")
        );
    }

    #[test]
    fn possessive_and_call_me_shapes_capture_proper_names() {
        assert_eq!(
            extract_identity_name("my name's Sam Okafor").as_deref(),
            Some("Sam Okafor")
        );
        assert_eq!(
            extract_identity_name("call me Captain").as_deref(),
            Some("Captain")
        );
        assert_eq!(extract_identity_name("call me by your name"), None);
    }

    #[test]
    fn i_am_captures_only_proper_names() {
        assert_eq!(
            extract_identity_name("i am Nikhil").as_deref(),
            Some("Nikhil")
        );
        assert_eq!(
            extract_identity_name("i'm Alexandr"),
            extract_identity_name("i am Alexandr")
        );
        // A state, not a name — lowercase after "i am".
        assert_eq!(extract_identity_name("I am tired"), None);
        assert_eq!(extract_identity_name("i'm not Priya"), None);
    }

    #[test]
    fn non_identity_text_never_captures() {
        assert_eq!(extract_identity_name("What's my name?"), None);
        assert_eq!(extract_identity_name("What was that song's name?"), None);
        assert_eq!(
            extract_identity_name("list the folders on my desktop"),
            None
        );
        assert_eq!(extract_identity_name("remember to draft the email"), None);
        // Empty/broken tails never capture ("my name is ...?").
        assert_eq!(extract_identity_name("my name is ...?"), None);
    }

    #[test]
    fn identity_round_trips_through_the_vault_and_newest_wins() {
        let dir = tempfile::tempdir().unwrap();
        let vault_root = dir.path().join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-owner-identity-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-owner-identity-pw").unwrap();
        assert!(load_owner_identity(&vault_root, &vault).is_none());
        let first = OwnerIdentity {
            kind: OWNER_IDENTITY_KIND.to_string(),
            schema: OWNER_IDENTITY_SCHEMA,
            name: "Alexandr".to_string(),
            source_record_id: "r1".to_string(),
            source_session_id: "s1".to_string(),
            updated_at: "2026-10-31T01:00:00Z".to_string(),
        };
        let checks = std::cell::Cell::new(0);
        assert!(!capture_turn_identity(
            &mut vault,
            "r1",
            "call me Late",
            "s1",
            &first.updated_at,
            &|| {
                checks.set(checks.get() + 1);
                checks.get() == 1
            }
        ));
        assert!(load_owner_identity(&vault_root, &vault).is_none());
        save_owner_identity(&mut vault, &first).unwrap();
        let second = OwnerIdentity {
            name: "Alexa Sharma".to_string(),
            updated_at: "2026-11-01T01:00:00Z".to_string(),
            source_record_id: "r2".to_string(),
            ..first.clone()
        };
        save_owner_identity(&mut vault, &second).unwrap();
        assert!(!capture_turn_identity(
            &mut vault,
            "r1",
            "call me Old",
            "s1",
            &first.updated_at,
            &|| true
        ));
        let loaded = load_owner_identity(&vault_root, &vault).unwrap();
        assert_eq!(loaded.name, "Alexa Sharma");
        assert_eq!(loaded.source_record_id, "r2");
        assert!(!capture_turn_identity(
            &mut vault,
            "r4",
            "call me Alexa Sharma",
            "s1",
            "2026-11-04T00:00:00Z",
            &|| true
        ));
        assert!(!capture_turn_identity(
            &mut vault,
            "r3",
            "call me Older",
            "s1",
            "2026-11-03T00:00:00Z",
            &|| true
        ));
        let retained = load_owner_identity(&vault_root, &vault).unwrap();
        assert_eq!(retained.name, "Alexa Sharma");
        assert_eq!(retained.source_record_id, "r4");
    }

    #[test]
    fn sweep_prefers_the_latest_stating_and_skips_a_fresh_record() {
        let dir = tempfile::tempdir().unwrap();
        let vault_root = dir.path().join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-owner-identity-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-owner-identity-pw").unwrap();
        let t1 = crate::chat_memory::ChatTurn::new("s1", "my name is Old", "Hello!");
        let t2 = crate::chat_memory::ChatTurn::new("s2", "call me New", "Done");
        crate::chat_memory::save_chat_turn_to_vault(&mut vault, &t1).unwrap();
        let r2 = crate::chat_memory::save_chat_turn_to_vault(&mut vault, &t2).unwrap();
        let session = crate::semantic_memory::Session::capture(&vault, &vault_root).unwrap();
        let shared = std::sync::Mutex::new(Some(vault));
        let sweep = || crate::semantic_memory::sweep_identity(&shared, &session, &|| true);
        assert!(sweep());
        let loaded =
            load_owner_identity(&vault_root, shared.lock().unwrap().as_ref().unwrap()).unwrap();
        assert_eq!(loaded.name, "New");
        assert_eq!(loaded.source_record_id, r2);
        // A repeat sweep over an identical history writes nothing.
        assert!(!sweep());
        // And a restatement of the SAME name never creates a new identity
        // record (the count below stays at exactly one owner_identity).
        crate::chat_memory::save_chat_turn_to_vault(shared.lock().unwrap().as_mut().unwrap(), &t1)
            .unwrap();
        let t3 = crate::chat_memory::ChatTurn::new("s3", "call me New", "ok");
        crate::chat_memory::save_chat_turn_to_vault(shared.lock().unwrap().as_mut().unwrap(), &t3)
            .unwrap();
        assert!(!sweep());
        let vault = shared.into_inner().unwrap().unwrap();
        let identity_records: Vec<_> = crate::documents::scan_record_metadata(&vault_root)
            .into_iter()
            .filter(|entry| !entry.tombstone && entry.record_type == RecordType::Memory)
            .filter_map(|entry| {
                let (record, plaintext) = vault.read_record(&entry.record_id).ok()?;
                let identity = serde_json::from_slice::<OwnerIdentity>(&plaintext).ok()?;
                (identity.kind == OWNER_IDENTITY_KIND).then_some(record)
            })
            .collect();
        assert_eq!(identity_records.len(), 1);
    }

    #[test]
    fn assistant_echo_is_accepted_only_with_three_turn_corroboration() {
        let echo =
            |name: &str| format!("You are {name}, a founder and tech leader in the AI space.");
        let turns: Vec<(String, crate::chat_memory::ChatTurn)> = vec![
            (
                "r1".into(),
                crate::chat_memory::ChatTurn::new("s1", "who am i?", &echo("Alexandr Example")),
            ),
            (
                "r2".into(),
                crate::chat_memory::ChatTurn::new("s2", "hi", &echo("Alexandr Example")),
            ),
            (
                "r3".into(),
                crate::chat_memory::ChatTurn::new("s3", "hello", &echo("Alexandr Example")),
            ),
        ];
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("UNOONE");
        let _ = Vault::create(&root, b"synthetic-owner-identity-pw").unwrap();
        let mut vault = Vault::open(&root).unwrap();
        vault.unlock(b"synthetic-owner-identity-pw").unwrap();
        let session = crate::semantic_memory::Session::capture(&vault, &root).unwrap();
        let shared = std::sync::Mutex::new(Some(vault));
        let mut ids = Vec::new();
        for (i, (_, turn)) in turns.iter().enumerate() {
            ids.push(
                crate::chat_memory::save_chat_turn_to_vault(
                    shared.lock().unwrap().as_mut().unwrap(),
                    turn,
                )
                .unwrap(),
            );
            assert_eq!(
                crate::semantic_memory::sweep_identity(&shared, &session, &|| true),
                i == 2
            );
        }
        assert_eq!(
            load_owner_identity(&root, shared.lock().unwrap().as_ref().unwrap())
                .unwrap()
                .name,
            "Alexandr Example"
        );
        let mut guard = shared.lock().unwrap();
        let active = guard.as_mut().unwrap();
        let anchor = load_owner_identity(&root, active).unwrap().source_record_id;
        let other = ids.iter().find(|id| **id != anchor).unwrap();
        active.delete_record(other, "DESKTOP", "test").unwrap();
        assert!(load_owner_identity(&root, active).is_none());
        assert!(assistant_name("You are right. You are welcome to ask more.").is_none());
    }

    #[test]
    fn identity_recalls_skip_foreign_memory_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let vault_root = dir.path().join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-owner-identity-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-owner-identity-pw").unwrap();
        // A turn embedding (different kind, same record type) must not load.
        let embed = crate::semantic_memory::turn_embedding_new("rec-x", "s1", vec![1.0; 768]);
        vault
            .write_record(
                Record::new(RecordType::Memory, "DESKTOP", "t"),
                &serde_json::to_vec(&embed).unwrap(),
            )
            .unwrap();
        assert!(load_owner_identity(&vault_root, &vault).is_none());
    }
}
