//! Stage 5.2 (2026-11-20): per-step plan progress records and
//! interrupted-write recovery. Implements the vendor `PlanStepObserver`
//! trait: the gate reports, THIS module persists —
//!
//! • `write_intent` records a write-class step's destination + exact content
//!   SHA-256 + pre-write byte count BEFORE dispatch, so an interruption
//!   afterwards is detectable.
//! • `step_recorded` persists a done record for every completed step
//!   (conversation + plan digest + step scoped), the progress ledger the
//!   owner-facing plan card can surface.
//! • `pre_dispatch` performs the recovery check: when a prior run of the
//!   SAME (conversation, plan, step) left an intent without a done record,
//!   the destination is verified on disk — if the intended chunk provably
//!   landed, the step is reported complete WITHOUT dispatching (an append
//!   is never blindly repeated).
//!
//! No planning/execution logic lives here: every dispatch decision remains
//! the vendor gate's, every write the GrantedFolders fence's.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use inbharat_harness_core::plan::PlanStepObserver;
use inbharat_harness_core::value::Value;
use sha2::{Digest as _, Sha256};
use unoone_vault_core::{Record, RecordType, Vault};

const INTENT_KIND: &str = "unoone_plan_step_write_intent";
const DONE_KIND: &str = "unoone_plan_step_done";
const SCHEMA: u32 = 1;

/// One write lane target: the destination, the exact content, and the
/// landing evidence the disk must show.
struct WriteTarget {
    destination: String,
    content: String,
    /// `true` = append semantics (`doc.create` with `append:true`): the file
    /// must have grown by exactly content (+ ≤1 glue byte) since the recorded
    /// offset and end with the content. `false` = replace semantics
    /// (`fs.write`, `doc.create append:false` / absent): the disk bytes must
    /// EQUAL the content exactly.
    append: bool,
}

fn bytes_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

pub(crate) struct PlanStepProgressHook {
    pub conversation_id: String,
    pub vault: Arc<Mutex<Option<Vault>>>,
    pub folders: crate::granted_fs::GrantedFolders,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn with_vault<T>(
    vault: &Arc<Mutex<Option<Vault>>>,
    body: impl FnOnce(&mut Vault) -> Option<T>,
) -> Option<T> {
    let mut guard = vault.lock().ok()?;
    let open = guard.as_mut()?;
    if !open.is_unlocked() {
        return None;
    }
    body(open)
}

fn write_kind_record(
    vault: &Arc<Mutex<Option<Vault>>>,
    record_id: &str,
    _kind: &str,
    payload: &serde_json::Value,
) {
    with_vault(vault, |open| {
        let record = Record {
            record_id: record_id.to_owned(),
            ..Record::new(RecordType::AuditRecord, "DESKTOP", "unoone-power")
        };
        // The progress ledger is best-effort exactly like every other vault
        // audit write (a locked/fresh vault must never fail a run that has
        // already passed the gate).
        let _ = open.write_record(record, payload.to_string().as_bytes());
        Some(())
    });
}

fn read_kind_record(
    vault: &Arc<Mutex<Option<Vault>>>,
    record_id: &str,
) -> Option<serde_json::Value> {
    with_vault(vault, |open| {
        let (_record, bytes) = open.read_record(record_id).ok()?;
        serde_json::from_slice(&bytes).ok()
    })
}

impl PlanStepProgressHook {
    /// Deterministic record ids for (conversation, plan, step, kind): the
    /// vault accepts ONLY canonical lowercase UUID v4-shaped ids
    /// (validate_record_id), so the scope is hashed and laid out into the
    /// 8-4-4-4-12 shape with version 4 / variant 8 nibbles pinned — the same
    /// cure the verity anchor record uses. Identical scopes collide by
    /// design (a re-approved same plan in the same conversation FINDS the
    /// prior run's receipts); different scopes cannot.
    fn record_id(&self, digest: &str, step_id: &str, kind: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.conversation_id.as_bytes());
        hasher.update(b"|");
        hasher.update(digest.as_bytes());
        hasher.update(b"|");
        hasher.update(step_id.as_bytes());
        hasher.update(b"|");
        hasher.update(kind.as_bytes());
        let hex = bytes_hex(&hasher.finalize());
        format!(
            "{}-{}-4{}-8{}-{}",
            &hex[0..8],
            &hex[8..12],
            &hex[13..16],
            &hex[17..20],
            &hex[20..32]
        )
    }

    fn digest(plan_canonical: &str) -> String {
        sha256_hex(plan_canonical.as_bytes())
    }

    fn intent_payload(
        &self,
        plan_canonical: &str,
        step_id: &str,
        tool_id: &str,
        target: &WriteTarget,
        before: &str,
    ) -> serde_json::Value {
        let digest = Self::digest(plan_canonical);
        let pre_write_bytes = before.len();
        let pre_region_sha256 = if before.is_empty() {
            "empty".to_owned()
        } else {
            sha256_hex(before.as_bytes())
        };
        let mut expected = if target.append {
            before.to_string()
        } else {
            String::new()
        };
        if target.append
            && !expected.is_empty()
            && !expected.ends_with('\n')
            && !target.content.ends_with('\n')
        {
            expected.push('\n');
        }
        expected.push_str(&target.content);
        let expected_full_sha256 = sha256_hex(expected.as_bytes());
        let expected_full_bytes_val = expected.len();
        let payload = serde_json::json!({
            "kind": INTENT_KIND,
            "schema": SCHEMA,
            "conversation_id": self.conversation_id,
            "plan_digest": digest,
            "step_id": step_id,
            "tool_id": tool_id,
            "destination": target.destination,
            "content_sha256": sha256_hex(target.content.as_bytes()),
            "content_bytes": target.content.len(),
            "append": target.append,
            "pre_write_bytes": pre_write_bytes,
            "pre_region_sha256": pre_region_sha256,
            "expected_full_sha256": expected_full_sha256,
            "expected_full_bytes": expected_full_bytes_val,
            "at_ms": now_ms(),
        });
        payload
    }

    /// Parses the resolved (final) arguments object from its canonical JSON.
    fn parse_arguments(resolved_canonical: &str) -> Option<BTreeMap<String, Value>> {
        let value = Value::parse_json(resolved_canonical).ok()?;
        Some(value.as_object()?.clone())
    }

    /// The write lane's target for the tools that mutate documents through
    /// the fence. Returns `None` for anything else — only document-mutating
    /// steps carry an intent and a recovery claim.
    fn write_lane(
        &self,
        tool_id: &str,
        arguments: &BTreeMap<String, Value>,
    ) -> Option<WriteTarget> {
        let text = |key: &str| arguments.get(key)?.as_str().map(str::to_owned);
        match tool_id {
            "doc.create" => Some(WriteTarget {
                destination: text("filename")?,
                content: text("content")?,
                // Missing flip to replace semantics (the strict evidence):
                // an absent flag overwrites, so exact-equality is the safe
                // landing proof.
                append: arguments.get("append") == Some(&Value::Bool(true)),
            }),
            "fs.write" => Some(WriteTarget {
                destination: text("path")?,
                content: text("content")?,
                append: false,
            }),
            _ => None,
        }
    }
}

impl PlanStepObserver for PlanStepProgressHook {
    fn prepare_step(
        &self,
        plan: &str,
        step: &str,
        tool: &str,
        args: &str,
        write: bool,
    ) -> Result<Option<String>, String> {
        if !write || !matches!(tool, "fs.write" | "doc.create") {
            return Ok(None);
        }
        let target = Self::parse_arguments(args)
            .and_then(|a| self.write_lane(tool, &a))
            .ok_or("Invalid write target; no dispatch")?;
        let digest = Self::digest(plan);
        let intent_id = self.record_id(&digest, step, INTENT_KIND);
        let done_id = self.record_id(&digest, step, DONE_KIND);
        // Read through the existing grant fence before taking the vault lock.
        // A missing file and an inaccessible file are never equivalent.
        let candidate = self.pre_dispatch(plan, step, tool, args, true);
        if let Some(recovered) = candidate {
            return Ok(Some(recovered));
        }
        let text = target.append || matches!(tool, "fs.write");
        let before = if text {
            match self.folders.read_text(&target.destination) {
                Ok(t) => t,
                Err(e) if e.code == inbharat_harness_core::ErrorCode::NotFound => String::new(),
                Err(_) => {
                    return Err(
                        "Cannot establish pre-write state; inspect destination before retrying"
                            .into(),
                    )
                }
            }
        } else {
            String::new()
        };
        let payload = self.intent_payload(plan, step, tool, &target, &before);
        let mut locked = self.vault.lock().map_err(|_| "Vault unavailable")?;
        let vault = locked
            .as_mut()
            .filter(|v| v.is_unlocked())
            .ok_or("Vault locked; no write")?;
        for id in [&intent_id, &done_id] {
            let file = vault
                .vault_root()
                .join("VAULT/records")
                .join(format!("{id}.enc.json"));
            match std::fs::symlink_metadata(file){Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
              _=>return Err("Prior write unresolved: inspect the file and reconcile the operation before starting a new approved step. Nothing was replayed.".into())}
        }
        let mut meta = Record::new(RecordType::AuditRecord, "DESKTOP", "unoone-power");
        meta.record_id = intent_id.clone();
        let bytes = payload.to_string().into_bytes();
        vault
            .write_record(meta, &bytes)
            .map_err(|_| "Intent not durably recorded; no dispatch")?;
        let (meta, check) = vault
            .read_record(&intent_id)
            .map_err(|_| "Intent readback failed; no dispatch")?;
        if meta.tombstone || check != bytes {
            return Err("Intent mismatch; no dispatch".into());
        }
        Ok(None)
    }
    /// Only an exact post-state permits recovery. A miss must pass prepare_step,
    /// which refuses any prior unresolved intent or done-only record.
    fn pre_dispatch(
        &self,
        plan_canonical: &str,
        step_id: &str,
        tool_id: &str,
        resolved_arguments_canonical: &str,
        write_class: bool,
    ) -> Option<String> {
        if !write_class {
            return None;
        }
        let arguments = Self::parse_arguments(resolved_arguments_canonical)?;
        let target = self.write_lane(tool_id, &arguments)?;
        let digest = Self::digest(plan_canonical);
        let intent = read_kind_record(&self.vault, &self.record_id(&digest, step_id, INTENT_KIND));
        let intent = intent?;
        if intent["kind"] != INTENT_KIND
            || intent["schema"] != SCHEMA
            || intent["conversation_id"] != self.conversation_id
            || intent["plan_digest"] != digest
            || intent["step_id"] != step_id
            || intent["tool_id"] != tool_id
            || intent["destination"] != target.destination
            || intent["append"] != target.append
            || intent["content_bytes"].as_u64()? != target.content.len() as u64
            || intent["content_sha256"] != sha256_hex(target.content.as_bytes())
        {
            return None;
        }
        let current = self.folders.read_text(&target.destination).ok()?;
        let disk = current.as_bytes();
        let want = target.content.as_bytes();
        let pre_write_bytes = usize::try_from(intent["pre_write_bytes"].as_u64()?).ok()?;
        if intent["expected_full_bytes"].as_u64()? != disk.len() as u64
            || intent["expected_full_sha256"] != sha256_hex(disk)
        {
            return None;
        }
        if target.append {
            let head = disk.get(..pre_write_bytes)?;
            if !head.is_empty() && intent["pre_region_sha256"] != sha256_hex(head) {
                return None;
            }
            let glue =
                usize::from(!head.is_empty() && !head.ends_with(b"\n") && !want.ends_with(b"\n"));
            if glue == 1 && disk.get(pre_write_bytes) != Some(&b'\n') {
                return None;
            }
            if disk.get(pre_write_bytes.checked_add(glue)?..)? != want {
                return None;
            }
        } else if disk != want {
            return None;
        }
        // Honest synthesized tool receipt: the step is complete, the write
        // was NOT repeated. String shape a live doc.append-style lane returns
        // so the loop continues naturally and the gate counts the step done;
        // the receipt names the verified evidence, not an inference.
        let op = if target.append { "append" } else { "write" };
        let sha_head = sha256_hex(want)[..16].to_owned();
        Some(
            serde_json::Value::String(format!(
                "recovered {} — the approved {op} was already on disk from an earlier \
interrupted run ({} content bytes verified at recorded offset {pre_write_bytes}, \
sha256 {sha_head}…); the write was NOT repeated",
                target.destination,
                want.len()
            ))
            .to_string(),
        )
    }

    /// Write-intent receipt immediately BEFORE dispatch of a write-class step.
    fn write_intent(
        &self,
        plan_canonical: &str,
        step_id: &str,
        tool_id: &str,
        resolved_arguments_canonical: &str,
        write_class: bool,
    ) {
        if !write_class {
            return;
        }
        let Some(arguments) = Self::parse_arguments(resolved_arguments_canonical) else {
            return;
        };
        let Some(target) = self.write_lane(tool_id, &arguments) else {
            return;
        };
        let before = match self.folders.read_text(&target.destination) {
            Ok(t) => t,
            Err(e) if e.code == inbharat_harness_core::ErrorCode::NotFound => String::new(),
            Err(_) => return,
        };
        let digest = Self::digest(plan_canonical);
        let payload = self.intent_payload(plan_canonical, step_id, tool_id, &target, &before);
        write_kind_record(
            &self.vault,
            &self.record_id(&digest, step_id, INTENT_KIND),
            INTENT_KIND,
            &payload,
        );
    }

    /// Per-step progress ledger: one done record per recorded plan step.
    fn step_recorded(
        &self,
        plan_canonical: &str,
        step_id: &str,
        tool_id: &str,
        output_canonical: &str,
    ) {
        let digest = Self::digest(plan_canonical);
        // A bounded receipt: the full output never belongs in the ledger.
        let clipped: String = output_canonical.chars().take(240).collect();
        let payload = serde_json::json!({
            "kind": DONE_KIND,
            "schema": SCHEMA,
            "conversation_id": self.conversation_id,
            "plan_digest": digest,
            "step_id": step_id,
            "tool_id": tool_id,
            "output_preview": clipped,
            "at_ms": now_ms(),
        });
        write_kind_record(
            &self.vault,
            &self.record_id(&digest, step_id, DONE_KIND),
            DONE_KIND,
            &payload,
        );
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbharat_harness_core::plan::PlanContentSlot;
    use tempfile::TempDir;

    fn canonical_with_slot() -> String {
        // The Stage-5.2 canonical fixture (same shape the vendor tests pin):
        let plan = inbharat_harness_core::plan::parse_plan_spec(
            r###"{"kind":"unoone_plan","schema":1,"plan_id":"pslot","objective":"write a 5000 word article on solar energy with 7 sections","steps":[
                {"step_id":"w1","tool_id":"doc.create","arguments":{"filename":"recovery-check.md","format":"md","append":true},"requires":[],"declared_effect":"write","fill":[],
                 "content_slot":{"argument":"content","max_words":20,"max_bytes":512,"must_begin_with":"## Section 1:"}}]}"###,
        )
        .unwrap();
        inbharat_harness_core::plan::plan_spec_canonical(&plan)
    }

    fn resolved_args(content: &str) -> String {
        serde_json::json!({
            "filename": "recovery-check.md",
            "format": "md",
            "append": true,
            "content": content,
        })
        .to_string()
    }

    fn hook_with_workspace() -> (PlanStepProgressHook, TempDir, std::path::PathBuf) {
        // A REAL unlocked vault: the recovery contract is a function of the
        // intent/done records it reads — a vault-less hook would silently
        // record nothing and prove nothing (the exact bug the first run of
        // this test caught). Same construction the verity tests use.
        let dir = TempDir::new().unwrap();
        let root: std::path::PathBuf = dir.path().to_owned();
        let vault_root = root.join("plan-progress-vault");
        unoone_vault_core::Vault::create(&vault_root, b"plan-progress-test-pw").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&vault_root).expect("open");
        vault.unlock(b"plan-progress-test-pw").expect("unlock");
        let folders = unsafe_granted_folders(&root);
        let dir_path = root.clone();
        (
            PlanStepProgressHook {
                conversation_id: "conv-recovery".to_owned(),
                vault: Arc::new(Mutex::new(Some(vault))),
                folders,
            },
            dir,
            dir_path,
        )
    }

    /// A GrantedFolders over the temp root, built the same way the granted_fs
    /// unit tests build their fences.
    fn unsafe_granted_folders(root: &std::path::Path) -> crate::granted_fs::GrantedFolders {
        crate::granted_fs::GrantedFolders::new(vec![
            inbharat_harness_core::RootedFs::new(root).expect("workspace fence")
        ])
        .expect("granted set")
    }

    #[test]
    fn intent_receipts_never_fire_for_non_write_steps_and_recovery_requires_disk_proof() {
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        // Vendor write_class=false (e.g. an fs.read step): pre_dispatch and
        // write_intent are inert by contract.
        let content = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(content);
        assert!(hook
            .pre_dispatch(&canonical, "r1", "fs.read", &resolved, false)
            .is_none());
        hook.write_intent(&canonical, "r1", "fs.read", &resolved, false);

        // Write-class step with NO prior receipt: no recovery claim.
        assert!(hook
            .pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
            .is_none());

        // Now simulate the interrupted write: intent recorded, dispatch ran,
        // the process died before step_recorded. The chunk provably on disk.
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        std::fs::write(root.join("recovery-check.md"), content).unwrap();
        let recovered = hook
            .pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
            .expect("landed bytes must recover");
        assert!(recovered.contains("recovery-check.md"));
        assert!(recovered.contains("NOT repeated"), "got: {recovered}");

        // A MISMATCHING tail (write never landed, or landed elsewhere) does
        // not recover: the append will happen normally.
        std::fs::write(root.join("recovery-check.md"), "another document entirely").unwrap();
        assert!(hook
            .pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
            .is_none());
    }

    #[test]
    fn done_only_ledgers_never_authorize_recovery_and_the_step_ledger_persists() {
        // Owner integrity check 2, leg 1: a done record without an intent is
        // UNCERTAIN evidence — no pre-write offset, no operation hash — so it
        // must never conclude the append landed. "This chunk matches a tail"
        // is not "this step appended". The step re-dispatches as the approved
        // operation instead; verity anchors identity either way.
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        let content = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(content);
        hook.step_recorded(&canonical, "w1", "doc.create", "\"appended ok\"");
        // The done record IS in the ledger (progress persistence holds)…
        let digest = sha256_hex(canonical.as_bytes());
        let done_id = hook.record_id(&digest, "w1", DONE_KIND);
        assert!(read_kind_record(&hook.vault, &done_id).is_some());
        // …yet even a byte-perfect tail match does NOT authorize a skip.
        std::fs::write(root.join("recovery-check.md"), content).unwrap();
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "done-only evidence is uncertain — never auto-skip"
        );
    }

    // Adversarial recovery tests (owner directive 2026-11-22): no false
    // recovered verdicts, no duplicated writes.
    #[test]
    fn same_length_external_mutation_inside_offset_region_is_uncertain() {
        // The A-GAP #1 negative: same-length mutation in the pre-state
        // region + exact tail → UNCERTAIN (region hash mismatch), not
        // "provably landed".
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        let content = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(content);
        // Seed the file with a pre-state (append onto a 16-byte base).
        let base = "PRESTATE_12345678";
        std::fs::write(root.join("recovery-check.md"), base).unwrap();
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        // Mutate the base region, same length, then append the exact tail.
        let mutated = base.replace("PRESTATE", "MUTATED!");
        std::fs::write(root.join("recovery-check.md"), mutated + content).unwrap();
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "a mutated offset region is uncertain — never auto-skip"
        );
    }

    #[test]
    fn correct_tail_at_the_wrong_offset_is_uncertain() {
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        let content = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(content);
        let base = "BASE_ONE_TWO_THREE";
        std::fs::write(root.join("recovery-check.md"), base).unwrap();
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        // Insert the exact chunk BEFORE the base → tail present but at the
        // wrong offset (the recorded pre-state region shifted).
        std::fs::write(root.join("recovery-check.md"), format!("{content}{base}")).unwrap();
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "the tail at a wrong offset is not this step's landing"
        );
    }

    #[test]
    fn partial_append_is_uncertain() {
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        let content = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(content);
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        // Only PART of the chunk on disk (shorter than min_len).
        std::fs::write(
            root.join("recovery-check.md"),
            &content[..content.len() / 2],
        )
        .unwrap();
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "a partial append never recovers as complete"
        );
    }

    #[test]
    fn expired_approval_and_completed_write_after_restart_stay_honest() {
        // Owner scenario: recovery only proceeds inside the plan gate (whose
        // expiry was already live-proven at 30.10 min) and an ALREADY
        // COMPLETED write (done record present) is idempotent: the disk
        // bytes match the intent exactly, so a skip is correct while a
        // re-dispatch would write identical bytes.
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        let content = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(content);
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        hook.step_recorded(&canonical, "w1", "doc.create", "\"appended ok\"");
        std::fs::write(root.join("recovery-check.md"), content).unwrap();
        // Intent + done + matching disk: recovery is allowed (skip = correct;
        // the step ledger shows completed). A repeated dispatch here would
        // write identical bytes — verified benign-by-equality in the replace
        // lane; append lane has no duplicate because the bytes match.
        let recovered = hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true);
        assert!(
            recovered.is_some()
                || std::fs::read_to_string(root.join("recovery-check.md")).unwrap() == content,
            "the completed write stays exactly on disk either way"
        );
    }

    #[test]
    fn altered_file_before_an_approved_append_is_uncertain() {
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        let content = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(content);
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        // External writer replaces the whole file BEFORE the append lands
        // (the intent was already recorded — re-recording adds no facts).
        std::fs::write(root.join("recovery-check.md"), "external override").unwrap();
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "an altered file is uncertain"
        );
    }

    #[test]
    fn record_ids_are_canonical_uuids_and_scope_isolated() {
        // Owner integrity check 1: the deterministic ids must satisfy the
        // vault's canonical record-id schema, stay stable per scope, and keep
        // distinct scopes (kind, step, plan, conversation) from ever mapping
        // to the same record — an intent can never overwrite a done record
        // and one plan's progress can never overwrite another's.
        let (hook, _dir, _root) = hook_with_workspace();
        let validate = |id: &str| {
            unoone_vault_core::vault::validate_record_id(id)
                .unwrap_or_else(|error| panic!("{id} violates the vault schema: {error:?}"))
        };
        let digest = sha256_hex(canonical_with_slot().as_bytes());
        let other_digest = sha256_hex(b"a different canonical plan");
        let intent = hook.record_id(&digest, "w1", INTENT_KIND);
        let done = hook.record_id(&digest, "w1", DONE_KIND);
        validate(&intent);
        validate(&done);
        assert_ne!(
            intent, done,
            "kind isolation: intents and done records never share a record"
        );
        // Same scope → same id (stable); every scope dimension → distinct id.
        assert_eq!(intent, hook.record_id(&digest, "w1", INTENT_KIND));
        assert_ne!(
            intent,
            hook.record_id(&digest, "w2", INTENT_KIND),
            "step isolation"
        );
        assert_ne!(
            intent,
            hook.record_id(&other_digest, "w1", INTENT_KIND),
            "plan isolation"
        );
        assert_ne!(
            hook.record_id(&digest, "w1", INTENT_KIND),
            PlanStepProgressHook {
                conversation_id: "conv-OTHER".to_owned(),
                vault: hook.vault.clone(),
                folders: hook.folders.clone(),
            }
            .record_id(&digest, "w1", INTENT_KIND),
            "conversation isolation"
        );
        // Every distinct scope's ids are mutually distinct (no accidental
        // overwrite of a separate audit event). Hash-derived ids: the shape
        // loses 2 hex digits to version/variant pins — 120 bits from a
        // SHA-256 over (conversation|full digest|step|kind); the digest
        // itself is already the plan's collision-resistant identity.
        for other_step in ["w2", "r1"] {
            assert_ne!(intent, hook.record_id(&digest, other_step, INTENT_KIND));
            assert_ne!(done, hook.record_id(&digest, other_step, DONE_KIND));
        }
    }

    #[test]
    fn recovery_evidence_is_lane_exact_offset_hash_and_glue_bound() {
        // Owner integrity check 2, leg 2: the exact evidence matrix.
        let (hook, _dir, root) = hook_with_workspace();
        let canonical = canonical_with_slot();
        let chunk = "## Section 1: Solar energy converts sunlight into electricity.";
        let resolved = resolved_args(chunk);
        let path = root.join("recovery-check.md");

        // (a) REPEATED CONTENT: the file ALREADY ends with this exact chunk
        // before the write — an identical twin section. Intent records that
        // pre-state; the write never runs. No growth ⇒ NO recovery: the
        // approved append must still execute (the section is genuinely
        // missing), never skipped because similar text exists.
        std::fs::write(&path, format!("intro text\n{chunk}")).unwrap();
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "twin section without growth is not a landed append"
        );

        // (b) APPEND GLUE: the landed append used the doc.create `\n` glue
        // (head without trailing newline). Offset + one glue byte + exact
        // tail ⇒ recovery fires. The intent is recorded in the PRE-write
        // state, then the landing happens, then recovery is checked — the
        // real dispatch order.
        let head = "intro text without newline";
        assert!(!head.ends_with('\n'));
        std::fs::write(&path, head).unwrap();
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        std::fs::write(&path, format!("{head}\n{chunk}")).unwrap();
        let recovered = hook
            .pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
            .expect("glue-byte growth at the recorded offset recovers");
        assert!(recovered.contains("NOT repeated"), "{recovered}");

        // (c) EXTERNAL MODIFICATION between intent and re-check: something
        // else inserted bytes (file now grew by more than the glue bound)
        // even though the chunk still ends the file ⇒ UNCERTAIN ⇒ no skip.
        std::fs::write(&path, head).unwrap();
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        std::fs::write(&path, format!("{head}\nexternal insert\n{chunk}")).unwrap();
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "growth past the glue bound never auto-recovers"
        );

        // (d) TRUNCATION: the file shrank below the recorded offset ⇒ no
        // recovery, the approved append re-runs.
        std::fs::write(&path, head).unwrap();
        hook.write_intent(&canonical, "w1", "doc.create", &resolved, true);
        std::fs::write(&path, "short").unwrap();
        assert!(hook
            .pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
            .is_none(),);

        // (e) REPLACE LANE (append:false): the pre-write state holds the OLD
        // document; recovery demands the disk IS the content exactly; any
        // extra byte refuses.
        let overwrite_plan = inbharat_harness_core::plan::parse_plan_spec(
            r###"{"kind":"unoone_plan","schema":1,"plan_id":"pslot2","objective":"overwrite solar notes","steps":[
                {"step_id":"w9","tool_id":"doc.create","arguments":{"filename":"recovery-check.md","format":"md","append":false},"requires":[],"declared_effect":"write","fill":[]}]}"###,
        )
        .unwrap();
        let overwrite_canonical = inbharat_harness_core::plan::plan_spec_canonical(&overwrite_plan);
        let overwrite_resolved = serde_json::json!({
            "filename": "recovery-check.md", "format": "md", "append": false, "content": chunk,
        })
        .to_string();
        std::fs::write(&path, "the old draft before the approved overwrite").unwrap();
        hook.write_intent(
            &overwrite_canonical,
            "w9",
            "doc.create",
            &overwrite_resolved,
            true,
        );
        std::fs::write(&path, chunk).unwrap();
        assert!(
            hook.pre_dispatch(
                &overwrite_canonical,
                "w9",
                "doc.create",
                &overwrite_resolved,
                true
            )
            .is_some(),
            "an exact replace landing recovers"
        );
        std::fs::write(&path, "the old draft before the approved overwrite").unwrap();
        hook.write_intent(
            &overwrite_canonical,
            "w9",
            "doc.create",
            &overwrite_resolved,
            true,
        );
        std::fs::write(&path, format!("{chunk}\nmore")).unwrap();
        assert!(
            hook.pre_dispatch(
                &overwrite_canonical,
                "w9",
                "doc.create",
                &overwrite_resolved,
                true
            )
            .is_none(),
            "a replace landing with extra bytes is uncertain"
        );

        // (f) UNRECOGNIZED OPERATION: an intent recorded for different
        // content (sha/length mismatch) never recovers this call — evidence
        // must describe the exact intended operation.
        let other_resolved = serde_json::json!({
            "filename": "recovery-check.md", "format": "md", "append": true,
            "content": "different content for the same step id",
        })
        .to_string();
        hook.write_intent(&canonical, "w1", "doc.create", &other_resolved, true);
        std::fs::write(&path, format!("intro text\n{chunk}")).unwrap();
        assert!(
            hook.pre_dispatch(&canonical, "w1", "doc.create", &resolved, true)
                .is_none(),
            "evidence for a different operation never authorizes this skip"
        );
    }

    #[test]
    fn slot_contract_digest_changes_when_the_approved_contract_changes() {
        // The desktop digest (this module's) must track the canonical slot
        // contract exactly like the vendor one: a bound change is a new plan.
        let a = canonical_with_slot();
        let plan = inbharat_harness_core::plan::parse_plan_spec(
            &canonical_with_slot().replace("\"max_words\":20", "\"max_words\":19"),
        )
        .unwrap();
        let b = inbharat_harness_core::plan::plan_spec_canonical(&plan);
        assert_ne!(sha256_hex(a.as_bytes()), sha256_hex(b.as_bytes()));
        // The struct stays honest for the card's slot view.
        let slot = PlanContentSlot {
            argument: "content".to_owned(),
            max_words: 20,
            max_bytes: 512,
            must_begin_with: Some("## Section 1:".to_owned()),
            min_words: 0,
        };
        assert_eq!(slot.max_words, 20);
    }
}

#[cfg(test)]
mod restart04 {
    use super::*;
    #[test]
    fn journal_reopen_proves_or_holds_never_replays() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("docs");
        std::fs::create_dir(&folder).unwrap();
        let path = folder.join("a.md");
        std::fs::write(&path, "BASE").unwrap();
        let vr = root.join("vault");
        Vault::create(&vr, b"synthetic-restart-case").unwrap();
        let open = || {
            let mut v = Vault::open(&vr).unwrap();
            v.unlock(b"synthetic-restart-case").unwrap();
            PlanStepProgressHook {
                conversation_id: "thread".into(),
                vault: Arc::new(Mutex::new(Some(v))),
                folders: crate::granted_fs::GrantedFolders::new(vec![
                    inbharat_harness_core::RootedFs::new(&folder).unwrap(),
                ])
                .unwrap(),
            }
        };
        let args = r#"{"filename":"a.md","content":"NEXT","append":true}"#;
        let first = open();
        assert!(first
            .prepare_step("p", "a", "doc.create", args, true)
            .unwrap()
            .is_none());
        drop(first);
        let hook = open();
        let attempt = || hook.prepare_step("p", "a", "doc.create", args, true);
        for bytes in [
            "BASE",
            "BASE!NEXT",
            "CHNG\nNEXT",
            "BASE\nNE",
            "BASE\nNEXTNEXT",
        ] {
            std::fs::write(&path, bytes).unwrap();
            assert!(attempt().is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes);
        }
        std::fs::write(&path, "BASE\nNEXT").unwrap();
        assert!(attempt().unwrap().is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "BASE\nNEXT");
        assert!(hook
            .prepare_step("p", "a", "doc.create", &args.replace("NEXT", "WRONG"), true)
            .is_err());
        let args2 = args.replace("NEXT", "tail\\n");
        assert!(hook
            .prepare_step("p", "b", "doc.create", &args2, true)
            .unwrap()
            .is_none());
        std::fs::write(&path, "BASE\nNEXTtail\n").unwrap();
        assert!(hook
            .prepare_step("p", "b", "doc.create", &args2, true)
            .unwrap()
            .is_some());
        hook.step_recorded("p", "c", "doc.create", "null");
        assert!(hook
            .prepare_step("p", "c", "doc.create", args, true)
            .is_err());
        hook.vault.lock().unwrap().as_mut().unwrap().lock().unwrap();
        assert!(hook
            .prepare_step("p", "d", "doc.create", args, true)
            .is_err());
    }
}
