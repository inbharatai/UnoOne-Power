//! Stage-5 owner plan approval (desktop pending state) — 2026-11-18,
//! owner GO "Plan-Specific Owner Approval implementation, SOURCE-ONLY".
//!
//! The vendor plan gate validates a model-authored plan structurally and
//! then calls THIS hook exactly once, before anything may execute. The hook
//! digest-binds the exact canonical plan, surfaces it to the actual owner
//! (a chat approval card + a real plan card), and releases ONLY on an
//! explicit owner decision delivered by the `plan_approval_decide` command.
//! Denial, expiry and run-cancellation fail the gate CLOSED. A standing
//! full-access grant never substitutes for plan-specific approval: this
//! release is the ONLY path into the gate's Executing phase when a hook is
//! installed, and everything dispatched afterwards still crosses the
//! non-bypassable dispatch chain (authorize → confirm → budget → sandbox →
//! execute → verify).
//!
//! Replaying an old approval is impossible by construction: the pending
//! entry created by THIS run is the only decision channel, the command
//! verifies the digest against the pending state (never against FE-supplied
//! plan content), and the entry is removed the moment the decision lands.
//! The encrypted-vault record is audit history, never a capability.

use crate::plan_cards;
use inbharat_harness_core::plan::{PlanApprovalHook, PlanApprovalRequest};
use inbharat_harness_core::CancellationToken;
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter as _};
use unoone_vault_core::{Record, RecordType, Vault};

/// One owner decision window; a pending approval never lives past it.
pub const APPROVAL_TTL_MS: u64 = 30 * 60 * 1000;

const RECORD_KIND: &str = "unoone_owner_plan_approval";

/// The owner-visible summary of one plan step.
#[derive(Clone, Debug, Serialize)]
pub struct PlanStepView {
    pub step_id: String,
    pub tool_id: String,
    pub declared_effect: String,
    pub arguments_canonical: String,
    /// Stage 5.2 slot disclosure: the card must show that ONE argument's
    /// value is generated AFTER approval, within the owner-approved bound —
    /// `None` for a fully-specified (non-slotted) step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_slot: Option<PlanSlotView>,
}

/// The owner-approved generation contract, exactly as it rides the canonical
/// plan (and therefore the digest — a change here is a fresh approval).
#[derive(Clone, Debug, Serialize)]
pub struct PlanSlotView {
    pub argument: String,
    pub max_words: u32,
    pub max_bytes: u32,
    /// Approved content floor (2026-11-21): owner-visible — a stub below it
    /// is vetoed. 0 = no floor.
    pub min_words: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub must_begin_with: Option<String>,
}

/// What the FE (and the rehydration command) sees while a decision is open.
#[derive(Clone, Debug, Serialize)]
pub struct PendingApprovalView {
    pub conversation_id: String,
    pub run_id: String,
    pub plan_digest: String,
    pub anchor: String,
    pub steps: Vec<PlanStepView>,
    /// Stage 5.2 deterministic-repair disclosure: the named repairs applied
    /// to a near-miss proposal before it validated. Empty when none — the
    /// owner always knows the card they are approving is a repaired form.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub repairs: Vec<String>,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

struct PendingState {
    /// `Some` once decided: `Ok(())` = approved, `Err(reason)` = the honest
    /// failure the gate will surface (denied / expired / cancelled).
    decision: Option<Result<(), String>>,
}

pub(crate) struct PendingApproval {
    view: PendingApprovalView,
    receipt_id: String,
    owner_decision: Mutex<()>,
    cancel: CancellationToken,
    /// The mirror plan card's plan_id (best-effort bookkeeping).
    plan_card_plan_id: Mutex<Option<String>>,
    state: Mutex<PendingState>,
    wake: Condvar,
}

impl PendingApproval {
    fn decide(&self, decision: Result<(), String>) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.decision.is_some() {
            return false;
        }
        state.decision = Some(decision);
        self.wake.notify_all();
        true
    }

    fn decision_now(&self) -> Option<Result<(), String>> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.decision.clone())
    }

    fn card_plan_id(&self) -> Option<String> {
        self.plan_card_plan_id
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }
}

static PENDING: Mutex<Option<HashMap<String, Arc<PendingApproval>>>> = Mutex::new(None);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Hex SHA-256 of the canonical plan — the approval binds to exactly this.
pub fn plan_digest(plan_canonical: &str) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(plan_canonical.as_bytes()) {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn pending_insert(pending: Arc<PendingApproval>) {
    if let Ok(mut guard) = PENDING.lock() {
        guard
            .get_or_insert_with(HashMap::new)
            .insert(pending.view.run_id.clone(), pending);
    }
}

/// The open approval for (conversation, exact digest) — the decision channel
/// is the digest the backend presented, never map iteration order. Returns
/// `Err(reason)` for anything that is not this pair's live window.
fn find_pending(conversation_id: &str, plan_digest: &str) -> Result<Arc<PendingApproval>, String> {
    let guard = PENDING
        .lock()
        .map_err(|_| "the approval state is unavailable".to_string())?;
    let map = match guard.as_ref() {
        Some(map) => map,
        None => return Err("no plan approval is pending for this conversation".to_string()),
    };
    let mut conversation_exists = false;
    let mut hit: Option<Arc<PendingApproval>> = None;
    for entry in map.values() {
        if entry.view.conversation_id == conversation_id {
            conversation_exists = true;
            if entry.view.plan_digest == plan_digest {
                hit = Some(entry.clone());
            }
        }
    }
    hit.ok_or_else(|| {
        if conversation_exists {
            "the submitted digest does not match the pending plan — refusing".to_string()
        } else {
            "no plan approval is pending for this conversation".to_string()
        }
    })
}

fn pending_remove(run_id: &str) {
    if let Ok(mut guard) = PENDING.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(run_id);
        }
    }
}

const RECEIPT_ERROR: &str =
    "Could not verify the encrypted approval receipt. No plan was released.";

// Desktop run IDs are counters, not Vault UUIDs. Use a fresh record ID per
// pending window and bind the original run ID inside the authenticated bytes.
fn record_approval_receipt(
    vault: &Arc<Mutex<Option<Vault>>>,
    decision: &str,
    pending: &PendingApproval,
    detail: &str,
) -> Result<(), &'static str> {
    let mut guard = vault.lock().map_err(|_| RECEIPT_ERROR)?;
    let open = guard
        .as_mut()
        .filter(|v| v.is_unlocked())
        .ok_or(RECEIPT_ERROR)?;
    let bytes = serde_json::to_vec(&serde_json::json!({
        "kind": RECORD_KIND,
        "schema": 1,
        "conversation_id": pending.view.conversation_id,
        "run_id": pending.view.run_id,
        "plan_digest": pending.view.plan_digest,
        "anchor": pending.view.anchor,
        "decision": decision,
        "detail": detail,
        "at_ms": now_ms(),
    }))
    .map_err(|_| RECEIPT_ERROR)?;
    let record = Record {
        record_id: pending.receipt_id.clone(),
        ..Record::new(RecordType::AuditRecord, "DESKTOP", "unoone-power")
    };
    open.write_record(record, &bytes)
        .map_err(|_| RECEIPT_ERROR)?;
    let (meta, actual) = open
        .read_record(&pending.receipt_id)
        .map_err(|_| RECEIPT_ERROR)?;
    if meta.tombstone
        || meta.record_type != RecordType::AuditRecord
        || meta.record_id != pending.receipt_id
        || actual != bytes
    {
        return Err(RECEIPT_ERROR);
    }
    Ok(())
}

fn prepare_mirror_card(
    vault: &Arc<Mutex<Option<Vault>>>,
    pending: &PendingApproval,
) -> Option<String> {
    let mut guard = vault.lock().ok()?;
    let open = guard.as_mut()?;
    if !open.is_unlocked() {
        return None;
    }
    let digest_head = &pending.view.plan_digest[..16.min(pending.view.plan_digest.len())];
    let card = plan_cards::PlanCard {
        kind: plan_cards::PLAN_KIND.to_string(),
        schema: plan_cards::PLAN_SCHEMA,
        plan_id: format!("plan-{}", uuid::Uuid::new_v4().simple()),
        entry_id: format!("run:{}", pending.view.run_id),
        conversation_id: pending.view.conversation_id.clone(),
        // The recorded task anchor — the owner's own request text.
        goal: crate::assistant::clip(&pending.view.anchor, 300),
        declared_need: String::new(),
        proposed_message: crate::assistant::clip(
            &format!(
                "Owner approval required before execution: this plan binds tool identities \
                 and exact arguments for {} step(s); nothing runs until you approve it.",
                pending.view.steps.len()
            ),
            1_200,
        ),
        lanes: Vec::new(),
        receipts: vec![plan_cards::PlanReceipt {
            event: "prepared".to_string(),
            at: plan_cards::now_iso(),
            detail: crate::assistant::clip(
                &format!("Canonical plan {digest_head}… awaiting owner approval — nothing has run"),
                240,
            ),
        }],
        created_at: plan_cards::now_iso(),
        updated_at: plan_cards::now_iso(),
    };
    plan_cards::save_plan(open, None, &card)
        .ok()
        .map(|()| card.plan_id)
}

fn append_card_receipt(
    vault: &Arc<Mutex<Option<Vault>>>,
    vault_root: &std::path::Path,
    plan_id: Option<&str>,
    event: &str,
    detail: &str,
) {
    let Some(plan_id) = plan_id else { return };
    if let Ok(mut guard) = vault.lock() {
        if let Some(open) = guard.as_mut() {
            if open.is_unlocked() {
                let _ = plan_cards::record_event(vault_root, open, plan_id, event, detail);
            }
        }
    }
}

/// The per-run hook installed on every anchored plan-gate run. Implements
/// the vendor `PlanApprovalHook`: it blocks the run loop's thread until the
/// owner decides, the window expires, or the run is cancelled.
pub struct OwnerApprovalHook {
    pub app: AppHandle,
    pub conversation_id: String,
    pub run_id: String,
    pub cancel: CancellationToken,
    pub vault: Arc<Mutex<Option<Vault>>>,
    pub vault_root: PathBuf,
}

impl PlanApprovalHook for OwnerApprovalHook {
    fn request_owner_approval(&self, request: &PlanApprovalRequest) -> Result<(), String> {
        let digest = plan_digest(&request.plan_canonical);
        let view = PendingApprovalView {
            conversation_id: self.conversation_id.clone(),
            run_id: self.run_id.clone(),
            plan_digest: digest,
            anchor: request.anchor.clone(),
            steps: request
                .steps
                .iter()
                .map(|step| crate::plan_approval::PlanStepView {
                    step_id: step.step_id.clone(),
                    tool_id: step.tool_id.clone(),
                    declared_effect: step.declared_effect.clone(),
                    arguments_canonical: step.arguments_canonical.clone(),
                    content_slot: step.content_slot.as_ref().map(|slot| {
                        crate::plan_approval::PlanSlotView {
                            argument: slot.argument.clone(),
                            max_words: slot.max_words,
                            max_bytes: slot.max_bytes,
                            min_words: slot.min_words,
                            must_begin_with: slot.must_begin_with.clone(),
                        }
                    }),
                })
                .collect(),
            repairs: request.repairs.clone(),
            created_at_ms: now_ms(),
            expires_at_ms: now_ms() + APPROVAL_TTL_MS,
        };
        let pending = Arc::new(PendingApproval {
            view,
            receipt_id: uuid::Uuid::new_v4().to_string(),
            owner_decision: Mutex::new(()),
            cancel: self.cancel.clone(),
            plan_card_plan_id: Mutex::new(None),
            state: Mutex::new(PendingState { decision: None }),
            wake: Condvar::new(),
        });
        let card_plan_id = prepare_mirror_card(&self.vault, &pending);
        if let Ok(mut slot) = pending.plan_card_plan_id.lock() {
            *slot = card_plan_id.clone();
        }
        let _ = self.app.emit(
            "plan-approval-request",
            serde_json::json!({
                "conversation_id": pending.view.conversation_id,
                "run_id": pending.view.run_id,
                "plan_digest": pending.view.plan_digest,
                "anchor": pending.view.anchor,
                "steps": pending.view.steps,
                "repairs": pending.view.repairs,
                "created_at_ms": pending.view.created_at_ms,
                "expires_at_ms": pending.view.expires_at_ms,
            }),
        );
        pending_insert(pending.clone());
        // Decision window. The run worker blocks here — budgets, leases and
        // the UI thread are untouched; the hold consumes nothing.
        loop {
            if now_ms() >= pending.view.expires_at_ms {
                pending.decide(Err(
                    "the approval window expired with no owner decision".to_owned()
                ));
                let _ = record_approval_receipt(
                    &self.vault,
                    "expired",
                    &pending,
                    "no owner decision arrived before the window closed",
                );
                append_card_receipt(
                    &self.vault,
                    &self.vault_root,
                    pending.card_plan_id().as_deref(),
                    "rejected",
                    "owner approval expired — nothing ran",
                );
                pending_remove(&self.run_id);
                return Err("owner approval expired with no owner decision".to_owned());
            }
            if self.cancel.is_cancelled() {
                pending.decide(Err("the run was cancelled before approval".to_owned()));
                let _ = record_approval_receipt(
                    &self.vault,
                    "cancelled",
                    &pending,
                    "the run was stopped before any owner decision landed",
                );
                append_card_receipt(
                    &self.vault,
                    &self.vault_root,
                    pending.card_plan_id().as_deref(),
                    "stopped",
                    "run cancelled while awaiting approval — nothing ran",
                );
                pending_remove(&self.run_id);
                return Err("owner approval interrupted: the run was cancelled".to_owned());
            }
            {
                let state = match pending.state.lock() {
                    Ok(state) => state,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if let Some(decision) = state.decision.clone() {
                    match decision {
                        Ok(()) => {
                            append_card_receipt(
                                &self.vault,
                                &self.vault_root,
                                pending.card_plan_id().as_deref(),
                                "executed",
                                "plan gate entered execution after owner approval",
                            );
                            pending_remove(&self.run_id);
                            return Ok(());
                        }
                        Err(reason) => {
                            pending_remove(&self.run_id);
                            return Err(reason);
                        }
                    }
                }
                // Sleep on the pending's own state lock so a decision made
                // mid-wait always wakes this thread immediately.
                let _ = pending
                    .wake
                    .wait_timeout(state, Duration::from_millis(1_000));
            }
        }
    }
}

/// The `plan_approval_decide` command body: verify digest + window against
/// the run's OWN pending state, write the durable receipt, then release.
/// Returns an honest error for anything that is not this run's open window —
/// stale digests, foreign conversations and expired windows all refuse.
pub fn decide_for_conversation(
    conversation_id: &str,
    plan_digest: &str,
    approved: bool,
    vault: &Arc<Mutex<Option<Vault>>>,
    vault_root: &std::path::Path,
) -> Result<PendingApprovalView, String> {
    let pending = find_pending(conversation_id, plan_digest.trim())?;
    // Serialize owner clicks, but leave the worker free to cancel or expire
    // the window during Vault I/O. Never hold pending.state across I/O.
    let _owner = pending
        .owner_decision
        .try_lock()
        .map_err(|_| "Approval unavailable")?;
    if pending.decision_now().is_some() {
        return Err("this approval was already decided".to_string());
    }
    let live = || {
        if pending.view.expires_at_ms <= now_ms() {
            Err("the approval window has expired")
        } else if pending.cancel.is_cancelled() {
            Err("the run was cancelled before approval")
        } else {
            Ok(())
        }
    };
    let close = |reason: &str| {
        pending.decide(Err(reason.to_owned()));
        reason.to_owned()
    };
    live().map_err(close)?;
    let card_plan_id = pending.card_plan_id();
    if approved {
        record_approval_receipt(vault, "approved", &pending, "explicit owner approval")
            .map_err(close)?;
        live().map_err(close)?;
        append_card_receipt(
            vault,
            vault_root,
            card_plan_id.as_deref(),
            "approved",
            "owner approved the exact validated canonical plan",
        );
        live().map_err(close)?;
        if !pending.decide(Ok(())) {
            return Err("Approval window closed before release".to_owned());
        }
    } else {
        let _ = record_approval_receipt(vault, "denied", &pending, "explicit owner denial");
        append_card_receipt(
            vault,
            vault_root,
            card_plan_id.as_deref(),
            "rejected",
            "owner denied the plan — nothing ran",
        );
        pending.decide(Err("the owner denied this plan".to_owned()));
    }
    Ok(pending.view.clone())
}

/// Views of every open window (FE rehydration after a reload).
pub fn pending_views() -> Vec<PendingApprovalView> {
    let guard = PENDING.lock().ok();
    match guard {
        Some(guard) => guard
            .as_ref()
            .map(|map| map.values().map(|entry| entry.view.clone()).collect())
            .unwrap_or_default(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_hex_sha256_and_deterministic() {
        let a = plan_digest("kind:unoone_plan");
        let b = plan_digest("kind:unoone_plan");
        assert_eq!(a.len(), 64);
        assert_eq!(a, b);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_hexdigit() && c == c.to_ascii_lowercase()));
    }

    #[test]
    fn different_plans_hash_differently() {
        assert_ne!(
            plan_digest("kind:unoone_plan|objective:a"),
            plan_digest("kind:unoone_plan|objective:b")
        );
    }

    #[test]
    fn decide_refuses_honestly_without_pending_state() {
        // No pending entry: every decision path is an honest refusal — the
        // command cannot fabricate a release.
        let vault = Arc::new(Mutex::new(None));
        let root = std::env::temp_dir();
        let verdict = decide_for_conversation(
            "conversation-with-no-pending",
            &plan_digest("kind:unoone_plan"),
            true,
            &vault,
            &root,
        );
        assert_eq!(
            verdict.err().as_deref(),
            Some("no plan approval is pending for this conversation"),
            "no pending state must mean no release"
        );
    }

    /// Inserts a pending window for the tests' own conversation and removes
    /// it at the end, so parallel tests never see each other's windows.
    fn stage_pending(
        conversation_id: &str,
        run_id: &str,
        objective: &str,
        expires_in_ms: i64,
    ) -> Arc<PendingApproval> {
        let pending = Arc::new(PendingApproval {
            receipt_id: uuid::Uuid::new_v4().to_string(),
            owner_decision: Mutex::new(()),
            cancel: CancellationToken::new(),
            view: PendingApprovalView {
                conversation_id: conversation_id.to_string(),
                run_id: run_id.to_string(),
                plan_digest: plan_digest(&format!("kind:unoone_plan|objective:{objective}")),
                anchor: "write a 5000 word article on solar energy with 7 sections".to_string(),
                steps: Vec::new(),
                repairs: Vec::new(),
                created_at_ms: now_ms(),
                expires_at_ms: (now_ms() as i64 + expires_in_ms) as u64,
            },
            plan_card_plan_id: Mutex::new(None),
            state: Mutex::new(PendingState { decision: None }),
            wake: Condvar::new(),
        });
        pending_insert(pending.clone());
        pending
    }

    fn cleanup(run_id: &str) {
        pending_remove(run_id);
        assert_eq!(
            pending_views().iter().any(|v| v.run_id == run_id),
            false,
            "test window must be removed"
        );
    }

    fn disposable_vault() -> (tempfile::TempDir, PathBuf, Arc<Mutex<Option<Vault>>>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        Vault::create(&root, b"synthetic-plan-fixture").unwrap();
        let mut open = Vault::open(&root).unwrap();
        open.unlock(b"synthetic-plan-fixture").unwrap();
        (dir, root, Arc::new(Mutex::new(Some(open))))
    }

    #[test]
    fn approved_numeric_run_has_exact_receipt_after_reopen() {
        let (_dir, root, vault) = disposable_vault();
        let p = stage_pending("receipt-ok", "412", "exact", APPROVAL_TTL_MS as i64);
        decide_for_conversation("receipt-ok", &p.view.plan_digest, true, &vault, &root).unwrap();
        assert_eq!(p.decision_now(), Some(Ok(())));
        drop(vault.lock().unwrap().take());
        let mut reopened = Vault::open(&root).unwrap();
        reopened.unlock(b"synthetic-plan-fixture").unwrap();
        let (meta, bytes) = reopened.read_record(&p.receipt_id).unwrap();
        assert_eq!(meta.record_type, RecordType::AuditRecord);
        assert_eq!(meta.record_id, p.receipt_id);
        let receipt: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(receipt["kind"], RECORD_KIND);
        assert_eq!(receipt["run_id"], "412");
        assert_eq!(receipt["conversation_id"], "receipt-ok");
        assert_eq!(receipt["plan_digest"], p.view.plan_digest);
        assert_eq!(receipt["anchor"], p.view.anchor);
        assert_eq!(receipt["decision"], "approved");
        cleanup("412");
    }

    fn must_close(p: &PendingApproval, vault: &Arc<Mutex<Option<Vault>>>, root: &std::path::Path) {
        let approve = || {
            decide_for_conversation(
                &p.view.conversation_id,
                &p.view.plan_digest,
                true,
                vault,
                root,
            )
        };
        assert_eq!(approve().unwrap_err(), RECEIPT_ERROR);
        assert_eq!(p.decision_now(), Some(Err(RECEIPT_ERROR.to_owned())));
        assert_eq!(approve().unwrap_err(), "this approval was already decided");
        cleanup(&p.view.run_id);
    }

    #[test]
    fn missing_vault_closes_approval() {
        let p = stage_pending("missing", "413", "missing", APPROVAL_TTL_MS as i64);
        must_close(&p, &Arc::new(Mutex::new(None)), &std::env::temp_dir());
    }

    #[test]
    fn storage_failure_and_locked_vault_close_approval() {
        let (_dir, root, vault) = disposable_vault();
        let p = stage_pending("io-fail", "414", "write", APPROVAL_TTL_MS as i64);
        // A directory cannot be atomically replaced by the encrypted file.
        let path = root
            .join("VAULT/records")
            .join(format!("{}.enc.json", p.receipt_id));
        std::fs::create_dir_all(&path).unwrap();
        must_close(&p, &vault, &root);
        assert!(path.is_dir());
        std::fs::remove_dir(path).unwrap();
        vault.lock().unwrap().as_mut().unwrap().lock().unwrap();
        let p = stage_pending("locked", "415", "locked", APPROVAL_TTL_MS as i64);
        must_close(&p, &vault, &root);
    }

    #[test]
    fn cancelled_window_cannot_be_approved() {
        let p = stage_pending("cancel", "416", "stop", APPROVAL_TTL_MS as i64);
        p.cancel.cancel(inbharat_harness_core::CancelCause::User);
        let vault = Arc::new(Mutex::new(None));
        assert_eq!(
            decide_for_conversation(
                "cancel",
                &p.view.plan_digest,
                true,
                &vault,
                &std::env::temp_dir()
            )
            .unwrap_err(),
            "the run was cancelled before approval"
        );
        assert!(matches!(p.decision_now(), Some(Err(_))));
        cleanup("416");
    }

    #[test]
    fn a_tampered_digest_never_releases_and_the_window_survives_for_the_real_owner() {
        let (_dir, root, vault) = disposable_vault();
        let pending = stage_pending(
            "conv-tamper",
            "run-tamper",
            "tamper-matrix",
            APPROVAL_TTL_MS as i64,
        );
        // A substituted digest (model- or FE-fabricated plan content) is
        // refused against the backend's OWN pending state — never released.
        let wrong = decide_for_conversation(
            "conv-tamper",
            &plan_digest("kind:unoone_plan|objective:TAMPERED"),
            true,
            &vault,
            &root,
        );
        assert!(
            wrong
                .err()
                .unwrap()
                .contains("does not match the pending plan"),
            "a digest mismatch must refuse"
        );
        // The window survives the tamper attempt, undecided.
        assert!(
            pending.decision_now().is_none(),
            "tampering must not decide the window"
        );
        // The genuine digest — the one this run presented — still releases.
        let real = decide_for_conversation(
            "conv-tamper",
            &pending.view.plan_digest,
            true,
            &vault,
            &root,
        );
        assert!(
            real.is_ok(),
            "the owner's genuine digest releases the window"
        );
        cleanup("run-tamper");
    }

    #[test]
    fn an_expired_window_consume_fails_closed_and_a_second_decision_is_refused() {
        let vault = Arc::new(Mutex::new(None));
        let root = std::env::temp_dir();
        let pending = stage_pending("conv-expiry", "run-expiry", "expiry-matrix", -1);
        let expired = decide_for_conversation(
            "conv-expiry",
            &pending.view.plan_digest,
            true,
            &vault,
            &root,
        );
        assert_eq!(
            expired.err().as_deref(),
            Some("the approval window has expired"),
            "an expired window never releases"
        );
        assert!(
            matches!(pending.decision_now(), Some(Err(_)),),
            "expiry decides the window CLOSED"
        );
        // Replay attempt on the spent window: refused, never a second release.
        let replay = decide_for_conversation(
            "conv-expiry",
            &pending.view.plan_digest,
            true,
            &vault,
            &root,
        );
        assert_eq!(
            replay.err().as_deref(),
            Some("this approval was already decided"),
            "a decided window cannot be decided again"
        );
        cleanup("run-expiry");
    }

    #[test]
    fn a_denied_window_stays_denied_across_replay_and_foreign_conversations() {
        let vault = Arc::new(Mutex::new(None));
        let root = std::env::temp_dir();
        let pending = stage_pending(
            "conv-deny",
            "run-deny",
            "deny-matrix",
            APPROVAL_TTL_MS as i64,
        );
        let denied =
            decide_for_conversation("conv-deny", &pending.view.plan_digest, false, &vault, &root);
        assert!(denied.is_ok(), "the owner's denial records cleanly");
        assert!(matches!(pending.decision_now(), Some(Err(_))));
        // Another conversation cannot approve or consume this run's window.
        let foreign = decide_for_conversation(
            "conv-DIFFERENT",
            &pending.view.plan_digest,
            true,
            &vault,
            &root,
        );
        assert_eq!(
            foreign.err().as_deref(),
            Some("no plan approval is pending for this conversation"),
            "another conversation cannot reach this window"
        );
        // And the denied window cannot be flipped to approved afterwards.
        assert_eq!(
            decide_for_conversation("conv-deny", &pending.view.plan_digest, true, &vault, &root)
                .err()
                .as_deref(),
            Some("this approval was already decided")
        );
        cleanup("run-deny");
    }

    #[test]
    fn decision_windows_are_bound_to_one_run_and_resolved_by_the_exact_digest() {
        // Two live windows in one conversation never share a decision channel:
        // the command resolves by (conversation, exact digest), never by map
        // iteration order — so approving one run's plan cannot release or
        // consume the other run's window (reruns never inherit decisions).
        let (_dir, root, vault) = disposable_vault();
        let first = stage_pending(
            "conv-two-runs",
            "run-one",
            "objective-one",
            APPROVAL_TTL_MS as i64,
        );
        let second = stage_pending(
            "conv-two-runs",
            "run-two",
            "objective-two",
            APPROVAL_TTL_MS as i64,
        );
        assert_ne!(
            first.view.plan_digest, second.view.plan_digest,
            "each run digests its own presented plan"
        );
        // A third, bogus digest matches NEITHER live window and decides nothing.
        let bogus = decide_for_conversation(
            "conv-two-runs",
            &plan_digest("kind:unoone_plan|objective:TAMPERED"),
            true,
            &vault,
            &root,
        );
        assert!(bogus
            .err()
            .unwrap()
            .contains("does not match the pending plan"));
        assert!(
            first.decision_now().is_none() && second.decision_now().is_none(),
            "a mismatched digest decides neither window"
        );
        // Approving run-one by ITS digest releases exactly that window.
        decide_for_conversation(
            "conv-two-runs",
            &first.view.plan_digest,
            true,
            &vault,
            &root,
        )
        .expect("the digest-resolved window is decidable");
        assert!(
            second.decision_now().is_none(),
            "a decision never leaks across runs"
        );
        // Bookkeeping: the awaiting run's hook removes its released window on
        // every branch — the test mirrors that action (there is no run thread
        // waiting on a hand-staged window).
        pending_remove("run-one");
        {
            let guard = PENDING.lock().unwrap();
            let map = guard.as_ref().unwrap();
            assert!(
                map.contains_key("run-two"),
                "the other run's window stays live"
            );
            assert!(
                !map.contains_key("run-one"),
                "the decided window is removed"
            );
        }
        // And run-two is still decidable by its own digest afterwards.
        decide_for_conversation(
            "conv-two-runs",
            &second.view.plan_digest,
            true,
            &vault,
            &root,
        )
        .expect("the second window resolves by its own digest");
        cleanup("run-two");
    }
}
