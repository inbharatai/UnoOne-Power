//! The persistent agent registry (agent-factory Phase-1, 2026-11-12).
//!
//! On-the-fly specialist composition (`agent.spawn` with instructions/tools)
//! already ships; this registry makes COMPOSED AGENTS PERSISTENT: a named,
//! saved, re-usable specialist that any later run can spawn by name — with
//! the same fail-closed discipline the live spawn lane enforces.
//!
//! HONESTY + SAFETY CONTRACT (mirrors web_connections + the spawn lane):
//! - A saved agent is a CONTRACT the parent may rely on: its tool list is
//!   validated at SAVE time against the audited desktop registry (unknown id
//!   refuses the save; nothing is silently dropped) and re-validated at SPAWN
//!   time by the existing narrow_registry gate (fail closed either way).
//! - Duplicate active names REFUSE — the registry never silently overwrites
//!   a named agent (remove first, then save). Tombstones keep the audit
//!   trail; a tombstoned name is free again.
//! - `created_by` is user or agent. An AGENT-authored entry carries the same
//!   validation; the registry itself never auto-promotes anything (matches
//!   the skill-ladder discipline: creation is honest, promotion is checked).
//! - Vault locked = honest error, never ghost state. One fixed record id —
//!   the singleton provider-store pattern — vault-id bound, never synced.
//! - The model cannot touch this registry through a tool yet: registry
//!   WRITES are command-side (owner-visible) this round. Spawn-BY-name (a
//!   read) is available through agent.spawn's `preset` argument, fail-closed.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use unoone_vault_core::{Record, RecordType, Vault};

// ---------------------------------------------------------------------------
// Registry record (fixed record-id, provider-store pattern)
// ---------------------------------------------------------------------------

pub const AGENT_REGISTRY_RECORD_ID: &str = "b1fd2f8f-2b5e-4a3b-9d6d-3f6a2db9c711";
pub const AGENT_REGISTRY_KIND: &str = "agent_registry";
pub const AGENT_REGISTRY_SCHEMA: u32 = 1;
const MAX_AGENTS: usize = 64;
const RECORD_MAX_BYTES: usize = 1024 * 1024;
const MAX_NAME_BYTES: usize = 64;
const MAX_DESCRIPTION_BYTES: usize = 300;
const MAX_ORIGIN_BYTES: usize = 300;
pub const MAX_INSTRUCTION_BYTES: usize = 4096; // == SubagentSpec::MAX_INSTRUCTIONS_BYTES
pub const MAX_TOOL_IDS: usize = 64; // == SubagentSpec::MAX_TOOL_IDS
const MAX_TOOL_ID_BYTES: usize = 128; // == SubagentSpec::MAX_TOOL_ID_BYTES

pub const AGENT_REGISTRY_LOCKED_MSG: &str =
    "vault locked; the agent registry is paused until the vault is unlocked";

/// One saved composed agent. Same shape as a live `agent.spawn` specialist
/// request, minus the one-off task: name + description + instructions + exact
/// tool subset + optional deterministic `verify`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AgentSpecEntry {
    /// Stable id: "agr-" + FNV-1a of the trimmed lowercase name (hex). The
    /// same name always maps to the same id while the entry lives.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Composed directives appended to the child's audited briefing.
    pub instructions: String,
    /// Exact tool ids the child carries. The registry never stores a phantom
    /// tool: save-time validation refuses unknown ids against the audited
    /// desktop registry, spawn-time validation refuses again.
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<RegistryVerify>,
    /// "user" | "agent" — who authored the entry (provenance, honest).
    pub created_by: String,
    /// How this agent came to be (task head / note). Never required to exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub saved_at: String,
    /// Tombstoned entries are kept for audit and never spawn.
    #[serde(default)]
    pub tombstone: bool,
    /// Spawn-attempt + verified-outcome counters (honest usage evidence,
    /// updated only through successful spawns; never a success claim).
    #[serde(default)]
    pub spawn_attempts: u32,
    #[serde(default)]
    pub verify_passes: u32,
    #[serde(default)]
    pub verify_failures: u32,
}

/// The deterministic completion check a saved agent carries (same semantics
/// as agent.spawn's verify block: the harness reads `path` back from disk
/// after the child returns and every `contains` entry must appear verbatim).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegistryVerify {
    pub path: String,
    #[serde(default)]
    pub contains: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentRegistry {
    kind: String,
    schema: u32,
    vault_id: String,
    agents: Vec<AgentSpecEntry>,
    updated_at: String,
}

impl AgentRegistry {
    fn fresh(vault_id: &str) -> Self {
        Self {
            kind: AGENT_REGISTRY_KIND.to_owned(),
            schema: AGENT_REGISTRY_SCHEMA,
            vault_id: vault_id.to_owned(),
            agents: Vec::new(),
            updated_at: chrono::Utc::now().to_rfc3339(),
        }
    }
}

fn load_registry(vault: &mut Vault) -> Result<AgentRegistry, String> {
    let vault_id = vault
        .vault_id()
        .ok_or_else(|| AGENT_REGISTRY_LOCKED_MSG.to_owned())?
        .to_owned();
    let path = vault
        .vault_root()
        .join("VAULT/records")
        .join(format!("{AGENT_REGISTRY_RECORD_ID}.enc.json"));
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() || meta.len() > (4 * RECORD_MAX_BYTES) as u64 {
                return Err("Agent registry envelope invalid; retained without reset".into());
            }
            let (record, bytes) = vault
                .read_record(AGENT_REGISTRY_RECORD_ID)
                .map_err(|_| "Cannot authenticate agent registry; retained without reset")?;
            if record.tombstone || bytes.len() > RECORD_MAX_BYTES {
                return Err("Agent registry tombstoned or oversized; retained".into());
            }
            let registry: AgentRegistry = serde_json::from_slice(&bytes)
                .map_err(|_| "Agent registry malformed; retained".to_string())?;
            if registry.kind != AGENT_REGISTRY_KIND
                || registry.schema != AGENT_REGISTRY_SCHEMA
                || registry.vault_id != vault_id
                || registry.agents.len() > MAX_AGENTS
            {
                return Err("Agent registry version/binding/bound mismatch; retained".into());
            }
            Ok(registry)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(AgentRegistry::fresh(&vault_id)),
        Err(_) => Err("Agent registry inaccessible; no reset".into()),
    }
}

fn save_registry(vault: &mut Vault, registry: &AgentRegistry) -> Result<(), String> {
    let bytes = serde_json::to_vec(registry).map_err(|e| format!("Registry encode failed: {e}"))?;
    if bytes.len() > RECORD_MAX_BYTES || registry.agents.len() > MAX_AGENTS {
        return Err("Agent registry bound reached; nothing evicted".into());
    }
    let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
    record.record_id = AGENT_REGISTRY_RECORD_ID.into();
    vault
        .write_record(record, &bytes)
        .map_err(|e| format!("Agent registry write failed: {e}"))
}

// ---------------------------------------------------------------------------
// Pure validation + id derivation (unit-tested, shared by save and spawn)
// ---------------------------------------------------------------------------

fn fnv1a(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub fn agent_spec_id(name: &str) -> String {
    format!("agr-{:08x}", fnv1a(&name.trim().to_lowercase()))
}

/// The one entry shape used by BOTH the save command and the spawn tool —
/// pure so tests exercise it directly. `known_tools: None` skips the
/// audited-registry check (unit tests); a real save always passes Some.
pub fn validate_agent_spec(
    name: &str,
    description: Option<&str>,
    instructions: &str,
    tools: &[String],
    verify: Option<&RegistryVerify>,
    created_by: &str,
    known_tools: Option<&[String]>,
) -> Result<AgentSpecEntry, String> {
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_NAME_BYTES {
        return Err(format!("name must be 1..={MAX_NAME_BYTES} bytes"));
    }
    if let Some(text) = description {
        if text.trim().len() > MAX_DESCRIPTION_BYTES {
            return Err(format!(
                "description must be at most {MAX_DESCRIPTION_BYTES} bytes"
            ));
        }
    }
    let instructions = instructions.trim();
    if instructions.is_empty() || instructions.len() > MAX_INSTRUCTION_BYTES {
        return Err(format!(
            "instructions must be 1..={MAX_INSTRUCTION_BYTES} bytes"
        ));
    }
    if tools.len() > MAX_TOOL_IDS {
        return Err(format!("tools must have at most {MAX_TOOL_IDS} entries"));
    }
    let mut seen = Vec::new();
    for id in tools {
        if id.is_empty() || id.len() > MAX_TOOL_ID_BYTES {
            return Err("every tool id must be a non-empty id of at most 128 bytes".into());
        }
        if seen.contains(id) {
            return Err(format!("duplicate tool id: {id}"));
        }
        seen.push(id.clone());
        if let Some(known) = known_tools {
            if !known.contains(id) {
                // Fail closed: the registry must never carry a phantom tool.
                return Err(format!("unknown tool id: {id}"));
            }
        }
    }
    if let Some(v) = verify {
        let path = v.path.trim();
        if path.is_empty() || path.len() > 1024 {
            return Err("verify.path must be 1..=1024 bytes".into());
        }
        if v.contains.is_empty() || v.contains.len() > 16 {
            return Err("verify.contains must hold 1..=16 strings".into());
        }
        for needle in &v.contains {
            let needle = needle.trim();
            if needle.is_empty() || needle.len() > 4096 {
                return Err("every verify.contains entry must be 1..=4096 bytes".into());
            }
        }
    }
    let created_by = match created_by.trim() {
        "user" => "user",
        "agent" => "agent",
        _ => return Err("created_by must be \"user\" or \"agent\"".into()),
    };
    Ok(AgentSpecEntry {
        id: agent_spec_id(name),
        name: name.to_owned(),
        description: description
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
        instructions: instructions.to_owned(),
        tools: tools.to_vec(),
        verify: verify.map(|v| RegistryVerify {
            path: v.path.trim().to_owned(),
            contains: v.contains.iter().map(|c| c.trim().to_owned()).collect(),
        }),
        created_by: created_by.to_owned(),
        origin: None,
        saved_at: chrono::Utc::now().to_rfc3339(),
        tombstone: false,
        spawn_attempts: 0,
        verify_passes: 0,
        verify_failures: 0,
    })
}

// ---------------------------------------------------------------------------
// Vault-facing operations (commands + the spawn tool share these)
// ---------------------------------------------------------------------------

pub struct AgentRegistryState {
    pub vault: Arc<Mutex<Option<Vault>>>,
}

/// The agent-authored save path (Factory Phase-2, 2026-11-12): the model's
/// `agent.registry_save` tool funnels through HERE, and created_by is forced
/// to "agent" — the caller cannot claim user authorship, so provenance in
/// the owner's settings panel is always true. Everything else is the exact
/// command-path validation: same byte caps, same audited-registry tool-id
/// check (a saved agent can never carry a tool spawn would refuse), same
/// add_entry duplicate refusal.
#[allow(clippy::too_many_arguments)]
pub fn save_agent_entry(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    name: &str,
    description: Option<&str>,
    instructions: &str,
    tools: Vec<String>,
    verify: Option<&RegistryVerify>,
    origin: Option<&str>,
    audited_tools: &[String],
) -> Result<AgentSpecEntry, String> {
    let mut entry = validate_agent_spec(
        name,
        description,
        instructions,
        &tools,
        verify,
        "agent",
        Some(audited_tools),
    )?;
    entry.origin = origin
        .map(|o| o.trim().chars().take(MAX_ORIGIN_BYTES).collect::<String>())
        .filter(|o| !o.is_empty());
    with_registry_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        add_entry(&mut registry, entry.clone())?;
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        save_registry(vault, &registry)?;
        Ok(entry)
    })
}

impl AgentRegistryState {
    pub fn new(vault: Arc<Mutex<Option<Vault>>>) -> Self {
        Self { vault }
    }
}

fn with_registry_vault<T>(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    op: impl FnOnce(&mut Vault) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = match vault_arc.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(vault) = guard.as_mut().filter(|vault| vault.master_key().is_some()) else {
        return Err(AGENT_REGISTRY_LOCKED_MSG.to_owned());
    };
    (op)(vault)
}

/// Look a saved agent up BY NAME (trimmed, case-insensitive) or by id, for
/// the spawn tool. Locked vault / unknown agent / tombstoned = None + a
/// precise reason string — the spawn tool turns the reason into an honest
/// failure the parent can read.
pub fn lookup_agent(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    query: &str,
) -> Result<Option<AgentSpecEntry>, String> {
    let query = query.trim();
    with_registry_vault(vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(registry
            .agents
            .iter()
            .find(|e| {
                !e.tombstone
                    && (e.id == query || e.name.trim().to_lowercase() == query.to_lowercase())
            })
            .cloned())
    })
}

/// Count a spawn attempt's honest outcome on the saved entry (usage evidence
/// only — the registry never records a success it did not verify). No-op when
/// the entry is gone or the vault is locked — counters are best-effort
/// evidence, never a source of failure for the run itself.
pub fn count_attempt(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    entry_id: &str,
    verified: Option<bool>,
) {
    let _ = with_registry_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        let now = chrono::Utc::now().to_rfc3339();
        if let Some(entry) = registry
            .agents
            .iter_mut()
            .find(|e| !e.tombstone && e.id == entry_id)
        {
            entry.spawn_attempts = entry.spawn_attempts.saturating_add(1);
            match verified {
                Some(true) => entry.verify_passes = entry.verify_passes.saturating_add(1),
                Some(false) => entry.verify_failures = entry.verify_failures.saturating_add(1),
                None => {}
            }
            registry.updated_at = now;
            save_registry(vault, &registry)?;
        }
        Ok::<(), String>(())
    });
}

/// The duplicate-name refusal, PURE so both the save command and tests
/// exercise the same rule: the registry never overwrites an active agent —
/// remove first, then save. Tombstoned names stay free again.
pub fn add_entry(registry: &mut AgentRegistry, entry: AgentSpecEntry) -> Result<(), String> {
    if registry
        .agents
        .iter()
        .any(|e| !e.tombstone && e.id == entry.id)
    {
        return Err(format!(
            "an active agent named \"{}\" already exists; remove it first — the registry never overwrites a named agent",
            entry.name
        ));
    }
    registry.agents.push(entry);
    Ok(())
}

// ---------------------------------------------------------------------------
// Tauri commands (owner-visible writes; the UI wires these next)
// ---------------------------------------------------------------------------

// Flat named args are the invoke contract; the fields stay owner-visible
// one by one rather than wrapped in a params struct.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn agent_registry_save(
    state: tauri::State<'_, AgentRegistryState>,
    app: tauri::AppHandle,
    name: String,
    description: Option<String>,
    instructions: String,
    tools: Option<Vec<String>>,
    verify: Option<RegistryVerify>,
    created_by: String,
    origin: Option<String>,
) -> Result<serde_json::Value, String> {
    // Save-time audited-registry validation: resolve the REAL tool ids from
    // the same builders the child executor uses, so a saved agent can never
    // rely on a tool it would be refused at spawn.
    let tools = tools.unwrap_or_default();
    if tools.len() > MAX_TOOL_IDS {
        return Err(format!("tools must have at most {MAX_TOOL_IDS} entries"));
    }
    let entry = validate_agent_spec(
        &name,
        description.as_deref(),
        &instructions,
        &tools,
        verify.as_ref(),
        &created_by,
        Some(&audited_tool_ids(&app)?),
    )?;
    with_registry_vault(&state.vault, |vault| {
        let mut registry = load_registry(vault)?;
        let mut entry = entry;
        entry.origin = origin
            .map(|o| o.trim().chars().take(MAX_ORIGIN_BYTES).collect::<String>())
            .filter(|o| !o.is_empty());
        add_entry(&mut registry, entry.clone())?;
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        save_registry(vault, &registry)?;
        Ok(serde_json::to_value(&entry).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub async fn agent_registry_list(
    state: tauri::State<'_, AgentRegistryState>,
) -> Result<serde_json::Value, String> {
    with_registry_vault(&state.vault, |vault| {
        let registry = load_registry(vault)?;
        Ok(serde_json::to_value(
            registry
                .agents
                .iter()
                .filter(|e| !e.tombstone)
                .collect::<Vec<_>>(),
        )
        .unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub async fn agent_registry_remove(
    state: tauri::State<'_, AgentRegistryState>,
    target: String,
) -> Result<bool, String> {
    with_registry_vault(&state.vault, |vault| {
        let mut registry = load_registry(vault)?;
        let target = target.trim().to_lowercase();
        let mut removed = false;
        for entry in registry.agents.iter_mut() {
            if !entry.tombstone
                && (entry.id == target || entry.name.trim().to_lowercase() == target)
            {
                entry.tombstone = true;
                removed = true;
            }
        }
        if removed {
            registry.updated_at = chrono::Utc::now().to_rfc3339();
            save_registry(vault, &registry)?;
        }
        Ok(removed)
    })
}

/// The audited desktop tool ids, from the same tool builders the child
/// executor registers (harness_bridge builds them from the live app states),
/// so save-time and spawn-time validation agree by construction, not by copy.
fn audited_tool_ids(app: &tauri::AppHandle) -> Result<Vec<String>, String> {
    crate::harness_bridge::audited_spawn_tool_ids(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, tools: &[&str]) -> AgentSpecEntry {
        let tools: Vec<String> = tools.iter().map(|s| s.to_string()).collect();
        validate_agent_spec(
            name,
            Some("does one narrow job"),
            "Use fs.read + fs.write only; verify every write on disk.",
            &tools,
            None,
            "user",
            Some(&[
                "fs.read".to_owned(),
                "fs.write".to_owned(),
                "browser.act".to_owned(),
            ]),
        )
        .expect("entry builds")
    }

    #[test]
    fn ids_are_stable_per_name_and_shape_is_fail_closed() {
        assert_eq!(
            agent_spec_id("Vault auditor"),
            agent_spec_id("  vault AUDITOR ")
        );
        let e = entry("vault-auditor", &["fs.read"]);
        assert!(e.id.starts_with("agr-"));
        assert_eq!(e.created_by, "user");
        // unknown tool refuses (fail closed, never silently dropped)
        let bad = validate_agent_spec(
            "x",
            None,
            "work",
            &["ghost.tool".to_owned()],
            None,
            "user",
            Some(&["fs.read".to_owned()]),
        );
        assert!(bad.is_err());
        // without a known set the check is skipped (test path)
        assert!(validate_agent_spec(
            "x",
            None,
            "work",
            &["ghost.tool".to_owned()],
            None,
            "user",
            None
        )
        .is_ok());
        // name / instructions bounds
        assert!(validate_agent_spec("  ", None, "work", &[], None, "user", None).is_err());
        assert!(validate_agent_spec("x", None, "  ", &[], None, "user", None).is_err());
        assert!(validate_agent_spec(
            "x",
            None,
            "w".repeat(MAX_INSTRUCTION_BYTES + 1).as_str(),
            &[],
            None,
            "user",
            None
        )
        .is_err());
        // created_by is an honest two-lane field
        assert!(validate_agent_spec("x", None, "work", &[], None, "autonomous", None).is_err());
        assert_eq!(
            validate_agent_spec("x", None, "work", &[], None, "agent", None)
                .expect("ok")
                .created_by,
            "agent"
        );
        // verify shape is checked
        let v = RegistryVerify {
            path: "  ".to_owned(),
            contains: vec![],
        };
        assert!(
            validate_agent_spec("x", None, "work", &[], Some(&v), "user", None).is_err(),
            "empty verify refuses"
        );
        let v = RegistryVerify {
            path: "out/x.md".to_owned(),
            contains: vec!["A".to_owned()],
        };
        let e = validate_agent_spec("x", None, "work", &[], Some(&v), "user", None).expect("ok");
        assert_eq!(e.verify, Some(v));
        // 17 needles refuse
        let too_many = RegistryVerify {
            path: "out/x.md".to_owned(),
            contains: (0..17).map(|i| format!("n{i}")).collect(),
        };
        assert!(
            validate_agent_spec("x", None, "work", &[], Some(&too_many), "user", None).is_err()
        );
    }

    #[test]
    fn the_registry_survives_an_encrypted_vault_and_refuses_overwrites() {
        let root = std::env::temp_dir().join(format!(
            "unoone-agentreg-vault-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("vault root");
        let password = b"agent-registry-check-1";
        unoone_vault_core::Vault::create(&root, password).expect("create");
        let vault = std::sync::Mutex::new({
            let mut v = unoone_vault_core::Vault::open(&root).expect("open");
            v.unlock(password).expect("unlock");
            Some(v)
        });
        let arc = Arc::new(vault);

        // save through the same path the command uses (add_entry + save)
        with_registry_vault(&arc, |vault| {
            let mut registry = load_registry(vault)?;
            let e1 = entry("vault-auditor", &["fs.read", "fs.write"]);
            add_entry(&mut registry, e1)?;
            registry.updated_at = chrono::Utc::now().to_rfc3339();
            save_registry(vault, &registry)?;
            Ok::<(), String>(())
        })
        .expect("save");

        // duplicate active name refuses — the registry never overwrites
        with_registry_vault(&arc, |vault| {
            let mut registry = load_registry(vault)?;
            let refusal = add_entry(&mut registry, entry("vault-auditor", &["fs.read"]))
                .expect_err("duplicate must refuse");
            assert!(
                refusal.contains("remove it first"),
                "refusal names the rule: {refusal}"
            );
            Ok::<(), String>(())
        })
        .expect("closure succeeds after the inner refusal");

        // lookup by NAME (case-insensitive, trimmed) and by id — and the
        // entry must load back byte-faithful from the encrypted vault.
        let hit = lookup_agent(&arc, "  Vault-Auditor ").expect("lookup");
        assert!(hit.is_some(), "active entry is found by name");
        let id = hit.as_ref().expect("entry").id.clone();
        let hit = lookup_agent(&arc, id.as_str()).expect("lookup");
        assert!(hit.is_some(), "active entry is found by id");
        let saved = lookup_agent(&arc, "vault-auditor")
            .expect("lookup")
            .expect("saved entry loads back");
        assert_eq!(saved.name, "vault-auditor");
        assert_eq!(
            saved.tools,
            vec!["fs.read".to_owned(), "fs.write".to_owned()]
        );
        assert_eq!(saved.created_by, "user");
        assert!(!saved.tombstone);
        assert_eq!(
            lookup_agent(&arc, "never-saved").expect("lookup"),
            None,
            "unknown agent is None, never guessed"
        );

        // tombstone the entry, then the name is free and lookups miss
        with_registry_vault(&arc, |vault| {
            let mut registry = load_registry(vault)?;
            for e in registry.agents.iter_mut() {
                e.tombstone = true;
            }
            registry.updated_at = chrono::Utc::now().to_rfc3339();
            save_registry(vault, &registry)?;
            Ok::<(), String>(())
        })
        .expect("tombstone");
        let missed = lookup_agent(&arc, "vault-auditor").expect("lookup");
        assert!(missed.is_none(), "tombstoned entries never spawn");

        // a tombstoned name is free again (audit trail kept, name released)
        with_registry_vault(&arc, |vault| {
            let mut registry = load_registry(vault)?;
            add_entry(&mut registry, entry("vault-auditor", &["fs.read"]))
                .expect("tombstoned name is free again");
            registry.updated_at = chrono::Utc::now().to_rfc3339();
            save_registry(vault, &registry)?;
            Ok::<(), String>(())
        })
        .expect("re-add after tombstone");

        // Attempt counting is best-effort and never fabricates: an unknown
        // id must leave the existing record unchanged.
        let before_unknown_attempt = lookup_agent(&arc, "vault-auditor")
            .expect("lookup before unknown attempt")
            .expect("existing agent");
        count_attempt(&arc, "agr-does-not-exist", Some(true));
        let after_unknown_attempt = lookup_agent(&arc, "vault-auditor")
            .expect("lookup after unknown attempt")
            .expect("existing agent");
        assert_eq!(
            after_unknown_attempt.spawn_attempts,
            before_unknown_attempt.spawn_attempts
        );
        assert_eq!(
            after_unknown_attempt.verify_passes,
            before_unknown_attempt.verify_passes
        );
        assert_eq!(
            after_unknown_attempt.verify_failures,
            before_unknown_attempt.verify_failures
        );

        // fixed singleton record at ContextSnapshot
        let mut g = arc.lock().expect("lock");
        let (record, _) = g
            .as_mut()
            .expect("vault")
            .read_record(AGENT_REGISTRY_RECORD_ID)
            .expect("record present");
        assert_eq!(record.record_type, RecordType::ContextSnapshot);
        assert_eq!(record.record_id, AGENT_REGISTRY_RECORD_ID);
    }

    /// Factory Phase-2: the agent-authored save path FORCES created_by to
    /// "agent", validates against the audited tool ids, and refuses a
    /// duplicate active name exactly like the owner-side command.
    #[test]
    fn agent_authored_save_forces_provenance_and_refuses_duplicates() {
        let root = std::env::temp_dir().join(format!(
            "unoone-agentreg-authored-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).expect("vault root");
        let password = b"agent-registry-check-2";
        unoone_vault_core::Vault::create(&root, password).expect("create");
        let vault = std::sync::Mutex::new({
            let mut v = unoone_vault_core::Vault::open(&root).expect("open");
            v.unlock(password).expect("unlock");
            Some(v)
        });
        let arc = Arc::new(vault);
        let audited = vec!["fs.read".to_owned(), "fs.write".to_owned()];

        let saved = save_agent_entry(
            &arc,
            "  model-built-reporter ",
            Some("reports on files it built"),
            "Use fs.write then fs.read to verify; report the file path.",
            vec!["fs.read".to_owned(), "fs.write".to_owned()],
            None,
            Some("saved by the model via agent.registry_save"),
            &audited,
        )
        .expect("authored save");
        assert_eq!(saved.created_by, "agent", "provenance is forced, not asked");
        assert_eq!(saved.name, "model-built-reporter", "name is trimmed");

        // the entry reads back byte-faithful and spawns by preset
        let hit = lookup_agent(&arc, "model-built-reporter")
            .expect("lookup")
            .expect("authored entry loads back");
        assert_eq!(hit.created_by, "agent");
        assert!(hit
            .origin
            .expect("origin captured")
            .contains("agent.registry_save"));

        // duplicate refuses exactly like the user path
        let refusal = save_agent_entry(
            &arc,
            "model-built-reporter",
            None,
            "second attempt",
            vec!["fs.read".to_owned()],
            None,
            None,
            &audited,
        )
        .expect_err("duplicate must refuse");
        assert!(
            refusal.contains("remove it first"),
            "refusal names the rule: {refusal}"
        );

        // an unknown tool id is refused at save, fail-closed
        let refusal = save_agent_entry(
            &arc,
            "phantom-tool-agent",
            None,
            "carry a tool that would be refused at spawn",
            vec!["fs.patch".to_owned()],
            None,
            None,
            &audited,
        )
        .expect_err("unknown tool must refuse");
        assert!(refusal.contains("unknown tool id"), "refusal: {refusal}");
    }
}
