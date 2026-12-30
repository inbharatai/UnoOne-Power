#![allow(dead_code)]
//! Task authorization identity only. Neither this record nor a `Binding`
//! authorizes inference, disclosure, local tool use, retries or settlement.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, sync::Mutex};
use unoone_vault_core::{Record, RecordType, Vault};
use uuid::Uuid;

// Dedicated encrypted record: legacy active-task readers/writers continue to
// use only their existing record. Never add fields to that legacy schema.
const RECORD: &str = "d377bd3d-35b6-43b4-9a2d-2430202a48d4";
const KIND: &str = "rc407-cloud-task-authorization";
const SCHEMA_V1: u32 = 1;
const SCHEMA: u32 = 2;
const MAX_ROWS: usize = 256;
const MAX_BYTES: usize = 128 * 1024;
const HOLD: &str =
    "Cloud task authorization unavailable; hold. No provider request was authorized.";

type Digest = [u8; 32];

/// Keep this in the native caller that owns an explicit new authorization
/// decision. Never construct it from IPC fields, a model, a task capture, or
/// a per-round review. Retry of this decision must reuse the same object.
pub(crate) struct NewDecision {
    id: Uuid,
    sequence: u64,
    owner: String,
    root: std::path::PathBuf,
    conversation: String,
    scope: Digest,
}

impl NewDecision {
    pub(crate) fn from_explicit_host_decision(
        slot: &Mutex<Option<Vault>>,
        conversation: &str,
        scope: Digest,
    ) -> Result<Self, &'static str> {
        if !valid_conversation(conversation) || scope == [0; 32] {
            return Err(HOLD);
        }
        let guard = slot.lock().map_err(|_| HOLD)?;
        let vault = guard.as_ref().ok_or(HOLD)?;
        let _transaction = super::journal08::transaction(vault)?;
        let owner = vault.vault_id().ok_or(HOLD)?.to_owned();
        let sequence = read(vault, &owner)?
            .map_or(0, |l| l.high_water)
            .checked_add(1)
            .ok_or(HOLD)?;
        Ok(Self {
            id: Uuid::new_v4(),
            sequence,
            owner,
            root: vault.vault_root().to_owned(),
            conversation: conversation.into(),
            scope,
        })
    }
}

/// An opaque native identity to bind before a Gateway may even consider
/// creating an attempt. It is not portable across Vaults or scope changes.
pub(crate) struct Binding {
    owner: String,
    root: std::path::PathBuf,
    conversation: String,
    scope: Digest,
    lineage: Uuid,
}
impl Binding {
    pub(crate) fn lineage(&self) -> Uuid {
        self.lineage
    }
    pub(crate) fn scope(&self) -> &[u8; 32] {
        &self.scope
    }
}

pub(crate) enum Intent<'a> {
    New(&'a NewDecision),
    Resume {
        conversation: &'a str,
        lineage: Uuid,
        scope: Digest,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    kind: String,
    schema: u32,
    owner: String,
    rows: Vec<Row>,
    #[serde(default)]
    high_water: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    decision: String,
    lineage: String,
    conversation: String,
    scope: Digest,
    revoked: bool,
    #[serde(default)]
    sequence: u64,
}

fn valid_conversation(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn id(value: &str) -> Result<Uuid, &'static str> {
    Uuid::parse_str(value)
        .ok()
        .filter(|id| {
            id.get_version_num() == 4
                && id.get_variant() == uuid::Variant::RFC4122
                && id.to_string() == value
        })
        .ok_or(HOLD)
}
fn validate(ledger: &Ledger, owner: &str) -> Result<(), &'static str> {
    let mut decisions = BTreeSet::new();
    let mut lineages = BTreeSet::new();
    let mut active = BTreeSet::new();
    let mut sequences = BTreeSet::new();
    if ledger.kind != KIND
        || !matches!(ledger.schema, SCHEMA_V1 | SCHEMA)
        || (ledger.schema == SCHEMA_V1 && ledger.high_water != 0)
        || ledger.owner != owner
        || ledger.rows.len() > MAX_ROWS
    {
        return Err(HOLD);
    }
    for row in &ledger.rows {
        if !decisions.insert(id(&row.decision)?)
            || !lineages.insert(id(&row.lineage)?)
            || !valid_conversation(&row.conversation)
            || row.scope == [0; 32]
            || row.sequence > ledger.high_water
            || (row.sequence != 0 && !sequences.insert(row.sequence))
            || (!row.revoked && !active.insert(row.conversation.as_str()))
        {
            return Err(HOLD);
        }
    }
    Ok(())
}
/// A revoked or replaced SB23 lineage is not disposable while its encrypted
/// stage ledger can still contain an unresolved provider/tool effect. Keep
/// that identity as a fence even when an unrelated conversation compacts old
/// rows. Delivered stages may be retired normally.
fn unresolved_sb23(vault: &Vault, row: &Row) -> Result<bool, &'static str> {
    let path = vault
        .vault_root()
        .join("VAULT/records")
        .join(format!("{}.enc.json", row.lineage));
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(HOLD),
        Ok(meta) if !meta.is_file() => return Err(HOLD),
        Ok(_) => {}
    }
    let (record, bytes) = vault.read_record(&row.lineage).map_err(|_| HOLD)?;
    if record.origin_platform != "sb23" {
        return Ok(false);
    }
    if record.tombstone || record.record_type != RecordType::ContextSnapshot {
        return Err(HOLD);
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| HOLD)?;
    let phase = value.get("phase").and_then(serde_json::Value::as_str).ok_or(HOLD)?;
    Ok(phase != "Delivered" && phase != "Abandoned")
}

fn read(vault: &Vault, owner: &str) -> Result<Option<Ledger>, &'static str> {
    let path = vault
        .vault_root()
        .join("VAULT/records")
        .join(format!("{RECORD}.enc.json"));
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() && meta.len() <= (4 * MAX_BYTES) as u64 => (),
        _ => return Err(HOLD),
    }
    let (record, bytes) = vault.read_record(RECORD).map_err(|_| HOLD)?;
    if record.tombstone
        || record.record_type != RecordType::ContextSnapshot
        || bytes.len() > MAX_BYTES
    {
        return Err(HOLD);
    }
    let ledger: Ledger = serde_json::from_slice(&bytes).map_err(|_| HOLD)?;
    validate(&ledger, owner)?;
    Ok(Some(ledger))
}
fn store(vault: &mut Vault, ledger: &Ledger) -> Result<Ledger, &'static str> {
    validate(ledger, &ledger.owner)?;
    let bytes = serde_json::to_vec(ledger).map_err(|_| HOLD)?;
    if bytes.len() > MAX_BYTES {
        return Err(HOLD);
    }
    let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
    record.record_id = RECORD.into();
    vault.write_record(record, &bytes).map_err(|_| HOLD)?;
    #[cfg(test)]
    if DROP_WRITE_ACK.with(|flag| flag.replace(false)) {
        return Err(HOLD);
    }
    // Immediate authenticated readback is required, but is not crash proof.
    let loaded = read(vault, &ledger.owner)?.ok_or(HOLD)?;
    if serde_json::to_vec(&loaded).map_err(|_| HOLD)? != bytes {
        return Err(HOLD);
    }
    Ok(loaded)
}
#[cfg(test)]
std::thread_local! { static DROP_WRITE_ACK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

// Recovery is deliberately not a Binding. It lets the trusted host identify
// a committed row after a lost return value. The host must separately approve
// Resume and reconcile any older attempts before egress; never initiate New.
pub(crate) fn recover_identity(
    slot: &Mutex<Option<Vault>>,
    conversation: &str,
    scope: Digest,
) -> Result<Uuid, &'static str> {
    let guard = slot.lock().map_err(|_| HOLD)?;
    let vault = guard.as_ref().ok_or(HOLD)?;
    let _transaction = super::journal08::transaction(vault)?;
    let owner = vault.vault_id().ok_or(HOLD)?;
    let ledger = read(vault, owner)?.ok_or(HOLD)?;
    let row = ledger
        .rows
        .iter()
        .find(|r| !r.revoked && r.conversation == conversation && r.scope == scope)
        .ok_or(HOLD)?;
    id(&row.lineage)
}

fn binding(
    vault: &Vault,
    ledger: &Ledger,
    conversation: &str,
    lineage: Uuid,
    scope: Digest,
) -> Result<Binding, &'static str> {
    let key = lineage.to_string();
    ledger
        .rows
        .iter()
        .find(|r| {
            !r.revoked && r.lineage == key && r.conversation == conversation && r.scope == scope
        })
        .ok_or(HOLD)?;
    Ok(Binding {
        owner: ledger.owner.clone(),
        root: vault.vault_root().to_owned(),
        conversation: conversation.into(),
        scope,
        lineage,
    })
}

/// Serialize with the current native journal, including independent handles.
/// A missing record means Resume fails; it is never implicit permission to
/// treat resume as New. New is idempotent only for the same native decision.
pub(crate) fn bind(
    vault: &Mutex<Option<Vault>>,
    intent: Intent<'_>,
) -> Result<Binding, &'static str> {
    let mut slot = vault.lock().map_err(|_| HOLD)?;
    let vault = slot.as_mut().ok_or(HOLD)?;
    let _transaction = super::journal08::transaction(vault)?;
    bind_in_transaction(vault, intent, false)
}

// Replacement is allowed only to the native owner-review entry after the
// same conversation worker and shared transaction proved no unresolved
// provider or local effects. It never reuses the predecessor authorization.
pub(crate) fn retire_completed_stage(vault:&mut Vault, decision:&NewDecision)->Result<(),&'static str>{
    if vault.vault_id()!=Some(&decision.owner) || vault.vault_root()!=decision.root {return Err(HOLD)}
    let Some(mut ledger)=read(vault,&decision.owner)? else{return Ok(())};
    if ledger.high_water.checked_add(1)!=Some(decision.sequence){return Err(HOLD)}
    let mut changed=false;
    for row in ledger.rows.iter_mut().filter(|r| !r.revoked && r.conversation==decision.conversation) {
        // Only a valid SB23 stage bound to this exact identity is eligible.
        // A failed authorization write leaves an Abandoned receipt that the
        // next exclusive admission can recognize. No active task is deleted.
        if unresolved_sb23(vault,row)? {
            if !crate::smartbridge_engine::sb23_host::retire_if_settled(vault,&row.lineage,&row.scope)
                .map_err(|_|HOLD)? {return Err(HOLD)}
        } else {
            let (record,b)=vault.read_record(&row.lineage).map_err(|_|HOLD)?;
            let data:serde_json::Value=serde_json::from_slice(&b).map_err(|_|HOLD)?;
            if record.origin_platform!="sb23" || record.tombstone || record.record_type!=RecordType::ContextSnapshot
                || data["lineage"]!=row.lineage || data["scope"]!=crate::smartbridge_store::digest(&row.scope)
                || !matches!(data["phase"].as_str(),Some("Abandoned"|"Delivered")) {return Err(HOLD)}
        }
        row.revoked=true;
        changed=true;
    }
    if changed { ledger.schema=SCHEMA;store(vault,&ledger)?; }
    Ok(())
}

pub(crate) fn bind_in_transaction(vault: &mut Vault, intent: Intent<'_>, replace: bool) -> Result<Binding, &'static str> {
    let owner = vault.vault_id().ok_or(HOLD)?.to_owned();
    let ledger = read(vault, &owner)?;
    match intent {
        Intent::Resume {
            conversation,
            lineage,
            scope,
        } => binding(vault, &ledger.ok_or(HOLD)?, conversation, lineage, scope),
        Intent::New(decision) => {
            if decision.owner != owner || decision.root != vault.vault_root() {
                return Err(HOLD);
            }
            let mut ledger = ledger.unwrap_or_else(|| Ledger {
                kind: KIND.into(),
                schema: SCHEMA,
                owner,
                rows: Vec::new(),
                high_water: 0,
            });
            let event = decision.id.to_string();
            if let Some(row) = ledger.rows.iter().find(|r| r.decision == event) {
                if row.sequence != decision.sequence {
                    return Err(HOLD);
                }
                return binding(
                    vault,
                    &ledger,
                    &decision.conversation,
                    id(&row.lineage)?,
                    decision.scope,
                );
            }
            if Some(decision.sequence) != ledger.high_water.checked_add(1) {
                return Err(HOLD);
            }
            // Never prune or replace an unresolved SB23 stage. Check before
            // mutating the identity ledger, including after restart/revoke.
            let mut unresolved = BTreeSet::new();
            for row in &ledger.rows {
                if unresolved_sb23(vault, row)? {
                    if row.conversation == decision.conversation {
                        return Err(HOLD);
                    }
                    unresolved.insert(row.lineage.clone());
                }
            }
            // Retired authorization identities may be pruned without granting
            // replay: their native sequence is permanently below the fence.
            // V1 decisions had no sequence; 01L-R2 cannot consume their New
            // tokens. This prunes identity rows ONLY, never attempt receipts.
            ledger.rows.retain(|row| {
                unresolved.contains(&row.lineage)
                    || (!row.revoked && !(replace && row.conversation == decision.conversation))
            });
            if ledger.rows.len() >= MAX_ROWS
                || ledger
                    .rows
                    .iter()
                    .any(|r| !r.revoked && r.conversation == decision.conversation)
            {
                return Err(HOLD);
            }
            let lineage = Uuid::new_v4();
            ledger.schema = SCHEMA;
            ledger.high_water = decision.sequence;
            ledger.rows.push(Row {
                decision: event,
                lineage: lineage.to_string(),
                conversation: decision.conversation.clone(),
                scope: decision.scope,
                revoked: false,
                sequence: decision.sequence,
            });
            let stored = store(vault, &ledger)?;
            binding(
                vault,
                &stored,
                &decision.conversation,
                lineage,
                decision.scope,
            )
        }
    }
}

/// Revokes this exact identity, never revokes a
/// successor. Revocation does not report unsent, settle or release attempts.
pub(crate) fn revoke(vault: &Mutex<Option<Vault>>, old: &Binding) -> Result<(), &'static str> {
    let mut slot = vault.lock().map_err(|_| HOLD)?;
    let vault = slot.as_mut().ok_or(HOLD)?;
    let _transaction = super::journal08::transaction(vault)?;
    revoke_in_transaction(vault, old)
}

pub(crate) fn revoke_in_transaction(vault: &mut Vault, old: &Binding) -> Result<(), &'static str> {
    if vault.vault_root() != old.root {
        return Err(HOLD);
    }
    let owner = vault
        .vault_id()
        .filter(|owner| *owner == old.owner)
        .ok_or(HOLD)?
        .to_owned();
    let mut ledger = read(vault, &owner)?.ok_or(HOLD)?;
    let key = old.lineage.to_string();
    let row = ledger
        .rows
        .iter_mut()
        .find(|r| r.lineage == key && r.conversation == old.conversation && r.scope == old.scope)
        .ok_or(HOLD)?;
    if !row.revoked {
        row.revoked = true;
        ledger.schema = SCHEMA;
        // A rejected/prepared New from before this revoke cannot later
        // replace the task merely because the old authorization ended.
        ledger.high_water = ledger.high_water.checked_add(1).ok_or(HOLD)?;
        store(vault, &ledger)?;
    }
    Ok(())
}

/// A new explicit user turn is the reconciliation point for a stale SB23
/// lineage. Mark its unresolved stage ledger abandoned (never delivered) and
/// revoke the identity so the conversation can continue without replaying the
/// old effect. The audit record is preserved.
pub(crate) fn revoke_conversation(
    vault: &Mutex<Option<Vault>>,
    conversation: &str,
) -> Result<usize, &'static str> {
    let mut slot = vault.lock().map_err(|_| HOLD)?;
    let vault = slot.as_mut().ok_or(HOLD)?;
    let _transaction = super::journal08::transaction(vault)?;
    let owner = vault.vault_id().ok_or(HOLD)?.to_owned();
    let mut ledger = read(vault, &owner)?.ok_or(HOLD)?;
    let mut to_abandon = Vec::new();
    for row in &ledger.rows {
        if row.conversation == conversation && !row.revoked && unresolved_sb23(vault, row)? {
            to_abandon.push(row.lineage.clone());
        }
    }
    for lineage in to_abandon {
        crate::smartbridge_engine::sb23_host::abandon_lineage(vault, &lineage)
            .map_err(|_| HOLD)?;
    }
    let mut revoked = 0usize;
    for row in ledger
        .rows
        .iter_mut()
        .filter(|r| r.conversation == conversation && !r.revoked)
    {
        row.revoked = true;
        revoked += 1;
    }
    if revoked > 0 {
        ledger.schema = SCHEMA;
        ledger.high_water = ledger
            .high_water
            .checked_add(revoked as u64)
            .ok_or(HOLD)?;
        store(vault, &ledger)?;
    }
    Ok(revoked)
}

/// In-process lineage check only. It is separate from durable round claims
/// and must never be used as an unsent receipt or provider authority.
pub(crate) struct RoundLineage<'a> {
    binding: &'a Binding,
    body: Digest,
}

pub(crate) fn check_binding_in_transaction(vault: &Vault, binding_ref: &Binding) -> Result<(), &'static str> {
    let owner = vault
        .vault_id()
        .filter(|owner| *owner == binding_ref.owner)
        .ok_or(HOLD)?;
    if vault.vault_root() != binding_ref.root {
        return Err(HOLD);
    }
    let ledger = read(vault, owner)?.ok_or(HOLD)?;
    binding(
        vault,
        &ledger,
        &binding_ref.conversation,
        binding_ref.lineage,
        binding_ref.scope,
    )?;
    Ok(())
}

impl<'a> RoundLineage<'a> {
    /// Check only lineage liveness before the Gateway's separate reservation.
    pub(crate) fn check_before_reservation(
        slot: &Mutex<Option<Vault>>,
        binding: &'a Binding,
        body: Digest,
    ) -> Result<Self, &'static str> {
        if body == [0; 32] {
            return Err(HOLD);
        }
        let guard = slot.lock().map_err(|_| HOLD)?;
        let vault = guard.as_ref().ok_or(HOLD)?;
        let _transaction = super::journal08::transaction(vault)?;
        check_binding_in_transaction(vault, binding)?;
        Ok(Self { binding, body })
    }

    /// One-shot lineage decision, serialized with revoke under the same
    /// Vault/journal locks. A future production dispatcher must combine this
    /// with exact durable attempt and its real transport entry, not use a
    /// successful check as a promise that authority is still live later.
    pub(crate) fn check_at_entry(
        self,
        slot: &Mutex<Option<Vault>>,
        body: Digest,
    ) -> Result<(), &'static str> {
        if body != self.body {
            return Err(HOLD);
        }
        let guard = slot.lock().map_err(|_| HOLD)?;
        let vault = guard.as_ref().ok_or(HOLD)?;
        let _transaction = super::journal08::transaction(vault)?;
        check_binding_in_transaction(vault, self.binding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PASS: &[u8] = b"RC407 disposable test password";
    const SCOPE: Digest = [8; 32];
    fn open(path: &std::path::Path) -> Mutex<Option<Vault>> {
        let mut vault = Vault::open(path).unwrap();
        vault.unlock(PASS).unwrap();
        Mutex::new(Some(vault))
    }
    fn new_vault() -> (tempfile::TempDir, Mutex<Option<Vault>>) {
        let dir = tempfile::tempdir().unwrap();
        Vault::create(dir.path(), PASS).unwrap();
        let vault = open(dir.path());
        (dir, vault)
    }
    fn decision(vault: &Mutex<Option<Vault>>, conversation: &str) -> NewDecision {
        NewDecision::from_explicit_host_decision(vault, conversation, SCOPE).unwrap()
    }
    fn resume(vault: &Mutex<Option<Vault>>, lineage: Uuid) -> Result<Binding, &'static str> {
        bind(
            vault,
            Intent::Resume {
                conversation: "conv",
                lineage,
                scope: SCOPE,
            },
        )
    }
    #[test]
    fn rc407_lineage_reopens_preserving_explicit_identity_and_legacy_ledger_bytes() {
        let (dir, vault) = new_vault();
        let legacy = {
            let mut slot = vault.lock().unwrap();
            let v = slot.as_mut().unwrap();
            let ledger = super::super::ActiveTaskLedger::fresh(v.vault_id().unwrap());
            super::super::save_ledger(v, &ledger).unwrap();
            v.read_record(super::super::ACTIVE_TASK_RECORD_ID)
                .unwrap()
                .1
        };
        assert!(resume(&vault, Uuid::new_v4()).is_err());
        let event = decision(&vault, "conv");
        let active = bind(&vault, Intent::New(&event)).unwrap();
        assert_eq!(
            bind(&vault, Intent::New(&event)).unwrap().lineage(),
            active.lineage()
        );
        drop(vault);
        let reopened = open(dir.path());
        assert_eq!(
            resume(&reopened, active.lineage()).unwrap().lineage(),
            active.lineage()
        );
        let mut slot = reopened.lock().unwrap();
        let v = slot.as_mut().unwrap();
        assert_eq!(
            v.read_record(super::super::ACTIVE_TASK_RECORD_ID)
                .unwrap()
                .1,
            legacy
        );
        assert!(super::super::load_ledger(v).is_ok());
    }
    #[test]
    fn rc407_lineage_rejects_mismatching_resume_and_does_not_rotate_an_active_identity() {
        let (_dir, vault) = new_vault();
        let intentional = decision(&vault, "conv");
        let old = bind(&vault, Intent::New(&intentional)).unwrap();
        for (conversation, scope) in [("wrong", SCOPE), ("conv", [2; 32])] {
            assert!(bind(
                &vault,
                Intent::Resume {
                    conversation,
                    lineage: old.lineage(),
                    scope
                }
            )
            .is_err());
        }
        let duplicate = decision(&vault, "conv");
        assert!(bind(&vault, Intent::New(&duplicate)).is_err());
        revoke(&vault, &old).unwrap();
        assert!(bind(&vault, Intent::New(&intentional)).is_err());
        assert!(resume(&vault, old.lineage()).is_err());
        assert!(bind(&vault, Intent::New(&duplicate)).is_err());
        let fresh = decision(&vault, "conv");
        let replacement = bind(&vault, Intent::New(&fresh)).unwrap();
        assert_ne!(replacement.lineage(), old.lineage());
        assert!(revoke(&vault, &old).is_err()); // compacted old ID cannot revoke its replacement
        assert!(resume(&vault, replacement.lineage()).is_ok());
    }
    #[test]
    fn rc407_lineage_uses_the_existing_journal_lock_across_handles() {
        let (dir, vault) = new_vault();
        let other = open(dir.path());
        let event = decision(&vault, "conv");
        let slot = other.lock().unwrap();
        let held = super::super::journal08::transaction(slot.as_ref().unwrap()).unwrap();
        assert!(bind(&vault, Intent::New(&event)).is_err());
        drop(held);
        let first = bind(&vault, Intent::New(&event)).unwrap();
        drop(slot);
        assert_eq!(
            resume(&other, first.lineage()).unwrap().lineage(),
            first.lineage()
        );
    }
    #[test]
    fn rc407_lineage_refuses_unknown_schema_without_resetting_it() {
        let (_dir, vault) = new_vault();
        let event = decision(&vault, "conv");
        let mut slot = vault.lock().unwrap();
        let v = slot.as_mut().unwrap();
        let bytes = serde_json::to_vec(&Ledger {
            kind: KIND.into(),
            schema: 99,
            owner: v.vault_id().unwrap().into(),
            rows: vec![],
            high_water: 0,
        })
        .unwrap();
        let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
        record.record_id = RECORD.into();
        v.write_record(record, &bytes).unwrap();
        drop(slot);
        assert!(bind(&vault, Intent::New(&event)).is_err());
        assert!(resume(&vault, Uuid::new_v4()).is_err());
        assert_eq!(
            vault
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .read_record(RECORD)
                .unwrap()
                .1,
            bytes
        );
    }
    #[test]
    fn rc407_lineage_survives_real_local_recapture_and_leaves_schema_two_receipts_unchanged() {
        let (_dir, vault) = new_vault();
        let goal = "write a comprehensive report";
        assert!(super::super::capture(&vault, goal, "conv") > 0);
        let first = super::super::bridge_identity(&vault, "conv")
            .unwrap()
            .unwrap();
        let event = decision(&vault, "conv");
        let active = bind(&vault, Intent::New(&event)).unwrap();
        assert!(super::super::record_stopped_run(&vault, "conv", goal, true) > 0);
        assert_ne!(
            super::super::bridge_identity(&vault, "conv")
                .unwrap()
                .unwrap(),
            first
        );
        let schema_two = {
            let mut slot = vault.lock().unwrap();
            let v = slot.as_mut().unwrap();
            let ledger = super::super::load_ledger(v).unwrap();
            let mut fixture = serde_json::to_value(ledger).unwrap();
            fixture["schema"] = serde_json::json!(2);
            fixture["action_receipts09"] = serde_json::json!([{"conversation":"conv", "nonce":"fixture", "tool":"fs.write", "arguments":"fixture", "task":SCOPE, "outcome":"VERIFIED_COMPLETE"}]);
            let fixture = serde_json::to_vec(&fixture).unwrap();
            let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
            record.record_id = super::super::ACTIVE_TASK_RECORD_ID.into();
            v.write_record(record, &fixture).unwrap();
            assert!(super::super::load_ledger(v).is_ok());
            fixture
        };
        assert_eq!(
            resume(&vault, active.lineage()).unwrap().lineage(),
            active.lineage()
        );
        revoke(&vault, &active).unwrap();
        let mut slot = vault.lock().unwrap();
        let v = slot.as_mut().unwrap();
        assert_eq!(
            v.read_record(super::super::ACTIVE_TASK_RECORD_ID)
                .unwrap()
                .1,
            schema_two
        );
        assert!(super::super::load_ledger(v).is_ok());
    }
    #[test]
    fn rc407_lineage_compacts_revoked_rows_but_cannot_reuse_an_old_decision() {
        let (_dir, vault) = new_vault();
        let stale = decision(&vault, "conv");
        let first = bind(&vault, Intent::New(&stale)).unwrap();
        revoke(&vault, &first).unwrap();
        let save_water = |vault: &Mutex<Option<Vault>>| {
            let mut slot = vault.lock().unwrap();
            let v = slot.as_mut().unwrap();
            let mut ledger = read(v, v.vault_id().unwrap()).unwrap().unwrap();
            for sequence in 2..=MAX_ROWS as u64 {
                ledger.rows.push(Row {
                    decision: Uuid::new_v4().to_string(),
                    lineage: Uuid::new_v4().to_string(),
                    conversation: "conv".into(),
                    scope: SCOPE,
                    revoked: true,
                    sequence,
                });
            }
            ledger.high_water = MAX_ROWS as u64;
            store(v, &ledger).unwrap();
        };
        save_water(&vault);
        let now = decision(&vault, "conv");
        let next = bind(&vault, Intent::New(&now)).unwrap();
        assert!(resume(&vault, first.lineage()).is_err());
        assert!(bind(&vault, Intent::New(&stale)).is_err());
        let slot = vault.lock().unwrap();
        let v = slot.as_ref().unwrap();
        let ledger = read(v, v.vault_id().unwrap()).unwrap().unwrap();
        assert_eq!(ledger.rows.len(), 1);
        assert_eq!(ledger.high_water, MAX_ROWS as u64 + 1);
        assert_ne!(next.lineage(), first.lineage());
    }

    #[test]
    fn rc407_lineage_recovers_an_acknowledgment_lost_after_commit_on_reopen() {
        let (dir, vault) = new_vault();
        let event = decision(&vault, "conv");
        DROP_WRITE_ACK.with(|flag| flag.set(true));
        assert!(bind(&vault, Intent::New(&event)).is_err());
        drop(event);
        drop(vault);
        let reopened = open(dir.path());
        assert!(recover_identity(&reopened, "conv", [99; 32]).is_err());
        let recovered = recover_identity(&reopened, "conv", SCOPE).unwrap();
        assert_eq!(resume(&reopened, recovered).unwrap().lineage(), recovered);
        assert!(bind(&reopened, Intent::New(&decision(&reopened, "conv"))).is_err());
    }

    #[test]
    fn rc407_lineage_migrates_v1_without_erasing_active_identity() {
        let (_dir, vault) = new_vault();
        let active = Uuid::new_v4();
        {
            let mut slot = vault.lock().unwrap();
            let v = slot.as_mut().unwrap();
            // Exact shape of the prior schema, with no v2 sequence fields.
            let body = serde_json::json!({"kind":KIND,"schema":1,"owner":v.vault_id().unwrap(),"rows":[
                {"decision":Uuid::new_v4().to_string(),"lineage":active.to_string(),"conversation":"conv","scope":SCOPE,"revoked":false},
                {"decision":Uuid::new_v4().to_string(),"lineage":Uuid::new_v4().to_string(),"conversation":"other","scope":SCOPE,"revoked":true}
            ]});
            let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
            record.record_id = RECORD.into();
            v.write_record(record, &serde_json::to_vec(&body).unwrap())
                .unwrap();
        }
        assert!(resume(&vault, active).is_ok());
        bind(&vault, Intent::New(&decision(&vault, "other"))).unwrap();
        assert!(resume(&vault, active).is_ok());
        let slot = vault.lock().unwrap();
        let v = slot.as_ref().unwrap();
        let ledger = read(v, v.vault_id().unwrap()).unwrap().unwrap();
        assert_eq!(
            (ledger.schema, ledger.high_water, ledger.rows.len()),
            (2, 1, 2)
        );
    }
    #[test]
    fn rc407_lineage_revocation_between_reservation_check_and_entry_fails_closed() {
        let (dir, vault) = new_vault();
        let other = open(dir.path());
        let checked = bind(&vault, Intent::New(&decision(&vault, "conv"))).unwrap();
        let completion = std::sync::Barrier::new(2);
        let round = RoundLineage::check_before_reservation(&vault, &checked, [9; 32]).unwrap();
        let wrong_body = RoundLineage::check_before_reservation(&vault, &checked, [9; 32]).unwrap();
        assert!(wrong_body.check_at_entry(&vault, [12; 32]).is_err());
        std::thread::scope(|threads| {
            let revoker = threads.spawn(|| {
                revoke(&other, &checked).unwrap();
                completion.wait();
            });
            completion.wait();
            assert!(round.check_at_entry(&vault, [9; 32]).is_err());
            revoker.join().unwrap();
        });
        assert!(RoundLineage::check_before_reservation(&vault, &checked, [9; 32]).is_err());
    }
}
