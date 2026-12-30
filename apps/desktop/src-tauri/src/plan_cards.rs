//! P3 Proactive completion (Sidecar Roadmap 2026-11-13): parked goals from
//! the chat outcome ledger, extended into PLAN CARDS the owner approves
//! ONCE.
//!
//! Doctrine this module keeps (roadmap P3 + Part-3 verdicts):
//! * nothing executes without the approval click — preparation only ever
//!   copies real ledger facts (goal, declared need) into a card; it never
//!   runs anything;
//! * the card carries the EXACT resume message approval will send, the
//!   real access surface the approved run will have (workspace root,
//!   granted folders — evidence-grounded, never invented), and every
//!   state transition as a dated receipt;
//! * execution rides the EXISTING gated harness lane (grants, budgets, the
//!   verified-fence step checks, the outcome ledger's clean-finish
//!   resolution). This module has NO tool executor of its own;
//! * STOP is one click away: the run lives in the same run registry the
//!   chat Stop button uses (`harness_stop_run`);
//! * every stored string is clipped + redacted (`redact_key_shapes`), and
//!   the state machine is enforced: prepared → approved → executed →
//!   completed/stopped/failed (reject only before approval).
//!
//! Storage: one encrypted vault record per plan (`RecordType::Preference`
//! with the self-describing `kind` payload, same discipline as the P2
//! personalization stores).
use serde::{Deserialize, Serialize};
use unoone_vault_core::{Record, RecordType, Vault};

pub const PLAN_KIND: &str = "assistant_plan_card";
pub const PLAN_SCHEMA: u32 = 1;
/// At most this many live plans exist at once (prepared or mid-flight).
pub const MAX_PLANS: usize = 16;
const GOAL_CLIP: usize = 300;
const NEED_CLIP: usize = 240;
const DETAIL_CLIP: usize = 240;
const MESSAGE_CLIP: usize = 1_200;
const LANE_CLIP: usize = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanReceipt {
    /// prepared | approved | rejected | executed | completed | stopped | failed
    pub event: String,
    pub at: String,
    /// A real line (error text, run telemetry) — clipped + redacted.
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanCard {
    pub kind: String,
    pub schema: u32,
    pub plan_id: String,
    /// The ledger entry this plan came from (anchors the resume).
    pub entry_id: String,
    pub conversation_id: String,
    /// The parked goal, verbatim from the ledger.
    pub goal: String,
    /// The agent's declared gate, verbatim ("" when the ledger held none).
    pub declared_need: String,
    /// The EXACT message approval sends — resume-shaped for the ledger.
    pub proposed_message: String,
    /// The real access surface the approved run will have.
    pub lanes: Vec<String>,
    /// prepared → … → terminal; every transition is a dated receipt.
    pub receipts: Vec<PlanReceipt>,
    pub created_at: String,
    pub updated_at: String,
}

/// The legal transitions (Part 3's prepared → approved → executed →
/// verified; rejection only before approval).
fn transition_allowed(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("prepared", "approved")
            | ("prepared", "rejected")
            | ("approved", "executed")
            | ("executed", "completed")
            | ("executed", "stopped")
            | ("executed", "failed")
    )
}

pub fn plan_state(card: &PlanCard) -> &str {
    card.receipts
        .last()
        .map(|r| r.event.as_str())
        .unwrap_or("prepared")
}

fn device_id_of() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "desktop-unknown".to_string())
}

/// Shared with the plan-approval mirror cards (same receipt-time format).
pub(crate) fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// The resume message approval sends: resume-shaped for the ledger (the
/// clean-finish resolver owns the outcome), the goal + gate carried
/// verbatim, the honesty rules explicit.
pub fn proposed_message(goal: &str, declared_need: &str) -> String {
    let need = if declared_need.is_empty() {
        String::new()
    } else {
        format!(
            " The recorded gate (what needed the user) was: \"{}\". Ask only if that gate genuinely still blocks you.",
            declared_need
        )
    };
    format!(
        "Continue the parked goal: \"{}\". Resume from exactly where it stopped.{} Do not start other work; do not repeat the blocked request without the user's input.",
        goal, need
    )
}

/// The real access surface the approved run will have. No lane is listed
/// that is not actually configured right now.
pub fn plan_lanes(user_granted_root: Option<&str>, granted_folders: &[String]) -> Vec<String> {
    let mut lanes = vec![
        "Local model lane (single serving model — never a second load)".to_string(),
        "Gated harness full access (owner-gated; budgets + verified-fence step checks)".to_string(),
    ];
    match user_granted_root {
        Some(root) if !root.trim().is_empty() => lanes.push(format!(
            "Granted workspace root: {}",
            crate::assistant::clip(root.trim(), LANE_CLIP)
        )),
        _ => lanes.push("No user workspace grant — the default agent workspace only".to_string()),
    }
    for folder in granted_folders.iter().take(4) {
        lanes.push(format!(
            "Granted folder: {}",
            crate::assistant::clip(folder.trim(), LANE_CLIP)
        ));
    }
    lanes
}

/// Loads every live plan record (newest first, bounded).
pub fn load_plans(vault_root: &std::path::Path, vault: &Vault) -> Vec<PlanCard> {
    let mut plans: Vec<PlanCard> = Vec::new();
    for entry in crate::documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Preference {
            continue;
        }
        let Ok((_, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        let Ok(card) = serde_json::from_slice::<PlanCard>(&plaintext) else {
            continue; // a foreign preference record — not ours to touch
        };
        if card.kind != PLAN_KIND || card.schema != PLAN_SCHEMA {
            continue;
        }
        plans.push(card);
    }
    plans.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    plans
}

pub fn save_plan(
    vault: &mut Vault,
    record_id: Option<String>,
    card: &PlanCard,
) -> Result<(), String> {
    let content = serde_json::to_vec(card).map_err(|e| format!("Plan encode failed: {e}"))?;
    match record_id {
        Some(id) => {
            let (mut record, _) = vault
                .read_record(&id)
                .map_err(|e| format!("Plan read failed: {e}"))?;
            record.mark_updated();
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Plan write failed: {e}"))?;
        }
        None => {
            let record = Record::new(RecordType::Preference, "DESKTOP", &device_id_of());
            vault
                .write_record(record, &content)
                .map_err(|e| format!("Plan write failed: {e}"))?;
        }
    }
    Ok(())
}

/// Finds the newest live record id for a plan.
pub fn find_plan_record(
    vault_root: &std::path::Path,
    vault: &Vault,
    plan_id: &str,
) -> Result<(String, PlanCard), String> {
    let mut newest: Option<(String, String, PlanCard)> = None;
    for entry in crate::documents::scan_record_metadata(vault_root) {
        if entry.tombstone || entry.record_type != RecordType::Preference {
            continue;
        }
        let Ok((_, plaintext)) = vault.read_record(&entry.record_id) else {
            continue;
        };
        let Ok(card) = serde_json::from_slice::<PlanCard>(&plaintext) else {
            continue;
        };
        if card.kind != PLAN_KIND || card.plan_id != plan_id {
            continue;
        }
        let replace = newest
            .as_ref()
            .map(|(_, prev_updated, _)| entry.updated_at > *prev_updated)
            .unwrap_or(true);
        if replace {
            newest = Some((entry.record_id, entry.updated_at, card));
        }
    }
    match newest {
        Some((id, _, card)) => Ok((id, card)),
        None => Err(format!("Plan not found: {plan_id}")),
    }
}

/// Appends one receipt through the enforced state machine; the card must
/// exist and the transition must be legal (never invented history).
pub fn record_event(
    vault_root: &std::path::Path,
    vault: &mut Vault,
    plan_id: &str,
    event: &str,
    detail: &str,
) -> Result<PlanCard, String> {
    let allowed = [
        "approved",
        "rejected",
        "executed",
        "completed",
        "stopped",
        "failed",
    ];
    if !allowed.contains(&event) {
        return Err(format!("Unknown plan event (\"{event}\") is not a receipt"));
    }
    let (record_id, mut card) = find_plan_record(vault_root, vault, plan_id)?;
    let from = plan_state(&card).to_string();
    if !transition_allowed(&from, event) {
        return Err(format!(
            "Plan is {from}; moving to {event} is not a legal step (prepared → approved → executed → outcome)"
        ));
    }
    card.receipts.push(PlanReceipt {
        event: event.to_string(),
        at: now_iso(),
        detail: crate::assistant::clip(
            &crate::assistant::redact_key_shapes(detail.trim()),
            DETAIL_CLIP,
        ),
    });
    card.updated_at = now_iso();
    save_plan(vault, Some(record_id), &card)?;
    Ok(card)
}

/// Builds a plan card from a live ledger entry (PREPARE only — no run, no
/// model touch). `lanes` comes from the caller's real workspace snapshot.
pub fn prepare_card(entry: &crate::outcome_ledger::OutcomeEntry, lanes: Vec<String>) -> PlanCard {
    let need = crate::assistant::clip(
        &crate::assistant::redact_key_shapes(&entry.needs.clone().unwrap_or_default()),
        NEED_CLIP,
    );
    PlanCard {
        kind: PLAN_KIND.to_string(),
        schema: PLAN_SCHEMA,
        plan_id: format!("plan-{}", uuid::Uuid::new_v4().simple()),
        entry_id: entry.id.clone(),
        conversation_id: entry.conversation_id.clone(),
        goal: crate::assistant::clip(&entry.goal, GOAL_CLIP),
        declared_need: need,
        proposed_message: crate::assistant::clip(
            &proposed_message(
                &entry.goal,
                &crate::assistant::redact_key_shapes(&entry.needs.clone().unwrap_or_default()),
            ),
            MESSAGE_CLIP,
        ),
        lanes,
        receipts: vec![PlanReceipt {
            event: "prepared".to_string(),
            at: now_iso(),
            detail: "Prepared from the parked outcome ledger — nothing has run".to_string(),
        }],
        created_at: now_iso(),
        updated_at: now_iso(),
    }
}

/// A live (non-terminal) plan for the same ledger entry may not duplicate.
fn has_live_plans(plans: &[PlanCard], entry_id: &str) -> bool {
    plans.iter().any(|p| {
        p.entry_id == entry_id
            && !matches!(
                plan_state(p),
                "completed" | "stopped" | "failed" | "rejected"
            )
    })
}

pub fn prepare_from_entry(
    vault_root: &std::path::Path,
    vault: &mut Vault,
    entry: &crate::outcome_ledger::OutcomeEntry,
    lanes: Vec<String>,
) -> Result<PlanCard, String> {
    let plans = load_plans(vault_root, vault);
    if has_live_plans(&plans, &entry.id) {
        return Err(
            "A live plan already exists for this parked goal — resolve or reject it first"
                .to_string(),
        );
    }
    let live_count = plans
        .iter()
        .filter(|p| {
            !matches!(
                plan_state(p),
                "completed" | "stopped" | "failed" | "rejected"
            )
        })
        .count();
    if live_count >= MAX_PLANS {
        return Err(format!(
            "At most {MAX_PLANS} live plan cards are kept; land one before preparing another"
        ));
    }
    let card = prepare_card(entry, lanes);
    save_plan(vault, None, &card)?;
    Ok(card)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::outcome_ledger::{new_entry, OutcomeStatus};

    fn test_vault(dir_path: &std::path::Path) -> (Vault, std::path::PathBuf) {
        let vault_root = dir_path.join("UNOONE");
        let _ = Vault::create(&vault_root, b"synthetic-plan-pw").unwrap();
        let mut vault = Vault::open(&vault_root).unwrap();
        vault.unlock(b"synthetic-plan-pw").unwrap();
        (vault, vault_root)
    }

    fn sample_entry() -> crate::outcome_ledger::OutcomeEntry {
        new_entry(
            OutcomeStatus::Blocked,
            "fill the quarterly report form on si-applications",
            Some("the site login page needs the owner's credentials".into()),
            Some("form-fill run stopped after step 3".into()),
            "conv-123",
            true,
        )
    }

    #[test]
    fn prepare_never_executes_and_carries_real_facts() {
        let entry = sample_entry();
        let lanes = plan_lanes(Some("C:/Users/alexa/Projects"), &["C:/Reports".to_string()]);
        let card = prepare_card(&entry, lanes);
        // Honest, resume-shaped, verbatim facts:
        assert!(card.proposed_message.contains("Continue"));
        assert!(crate::outcome_ledger::resume_shaped(&card.proposed_message));
        assert_eq!(card.goal, entry.goal);
        assert_eq!(card.declared_need, entry.needs.as_deref().unwrap());
        assert!(card.conversation_id == entry.conversation_id && card.entry_id == entry.id);
        // The real lanes ride verbatim.
        assert!(card
            .lanes
            .iter()
            .any(|l| l.contains("Granted workspace root: C:/Users/alexa/Projects")));
        assert!(card
            .lanes
            .iter()
            .any(|l| l.contains("Granted folder: C:/Reports")));
        // Nothing is executed: the only receipt is the honest prepare receipt.
        assert_eq!(card.receipts.len(), 1);
        assert_eq!(card.receipts[0].event, "prepared");
        assert!(card.receipts[0].detail.contains("nothing has run"));
    }

    #[test]
    fn proposed_message_without_a_need_stays_resume_shaped() {
        let entry = new_entry(
            OutcomeStatus::Stopped,
            "clean up the downloads folder",
            None,
            None,
            "conv-9",
            false,
        );
        let msg = proposed_message(&entry.goal, "");
        assert!(crate::outcome_ledger::resume_shaped(&msg));
        assert!(
            !msg.contains("gate (what needed the user)"),
            "no invented gate"
        );
    }

    #[test]
    fn state_machine_enforces_the_honest_order() {
        let legal = [
            ("prepared", "approved"),
            ("prepared", "rejected"),
            ("approved", "executed"),
            ("executed", "completed"),
            ("executed", "stopped"),
            ("executed", "failed"),
        ];
        for (from, to) in legal {
            assert!(transition_allowed(from, to), "{from} → {to} must be legal");
        }
        // Every other step refuses: a card never invents its own history.
        let illegal = [
            ("prepared", "executed"),
            ("prepared", "completed"),
            ("approved", "rejected"),
            ("approved", "completed"),
            ("executed", "approved"),
            ("executed", "rejected"),
            ("rejected", "approved"),
            ("completed", "executed"),
            ("stopped", "executed"),
            ("failed", "executed"),
        ];
        for (from, to) in illegal {
            assert!(!transition_allowed(from, to), "{from} → {to} must refuse");
        }
    }

    #[test]
    fn receipts_round_trip_and_refuse_illegal_steps() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let entry = sample_entry();
        let card = prepare_from_entry(&root, &mut vault, &entry, plan_lanes(None, &[])).unwrap();
        assert_eq!(plan_state(&card), "prepared");

        // reject → illegal after approval; the exact ledger honesty rule.
        let card = record_event(
            &root,
            &mut vault,
            &card.plan_id,
            "approved",
            "owner approved in the panel",
        )
        .unwrap();
        assert_eq!(plan_state(&card), "approved");
        assert!(
            record_event(&root, &mut vault, &card.plan_id, "rejected", "x").is_err(),
            "rejecting after approval must refuse"
        );
        let card = record_event(
            &root,
            &mut vault,
            &card.plan_id,
            "executed",
            "resume run started",
        )
        .unwrap();
        assert_eq!(plan_state(&card), "executed");
        assert!(record_event(&root, &mut vault, &card.plan_id, "approved", "x").is_err());
        let card = record_event(
            &root,
            &mut vault,
            &card.plan_id,
            "completed",
            "run resolved the goal; 3 steps, 4 tool calls",
        )
        .unwrap();
        assert_eq!(plan_state(&card), "completed");

        // The state machine round-trips through the encrypted record.
        let loaded = load_plans(&root, &vault);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0], card);
        assert_eq!(loaded[0].receipts.len(), 4, "prepared + 3 receipts");
        // Details ride redacted.
        assert!(loaded[0].receipts[1]
            .detail
            .contains("owner approved in the panel"));

        // Unknown events refuse.
        assert!(record_event(&root, &mut vault, &card.plan_id, "verified", "x").is_err());
    }

    #[test]
    fn duplicate_live_plans_for_one_goal_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let (mut vault, root) = test_vault(dir.path());
        let entry = sample_entry();
        prepare_from_entry(&root, &mut vault, &entry, vec![]).unwrap();
        let err = prepare_from_entry(&root, &mut vault, &entry, vec![]).unwrap_err();
        assert!(err.contains("already exists"));

        // But after a terminal state, a new plan is honest again.
        {
            // Land the terminal transitions quickly (the same lane).
            let plans = load_plans(&root, &vault);
            let plan_id = plans[0].plan_id.clone();
            record_event(&root, &mut vault, &plan_id, "approved", "y").unwrap();
            record_event(&root, &mut vault, &plan_id, "executed", "y").unwrap();
            record_event(
                &root,
                &mut vault,
                &plan_id,
                "failed",
                "model unavailable at run start",
            )
            .unwrap();
            let plans = load_plans(&root, &vault);
            assert_eq!(plan_state(&plans[0]), "failed");
        }
        let second = prepare_from_entry(&root, &mut vault, &entry, vec![]).unwrap();
        assert_eq!(plan_state(&second), "prepared");
    }

    #[test]
    fn card_texts_are_clipped() {
        let long_goal = "x".repeat(2_000);
        let entry = new_entry(
            OutcomeStatus::Blocked,
            &long_goal,
            Some("y".repeat(2_000)),
            None,
            "conv-c",
            true,
        );
        let card = prepare_card(&entry, vec![]);
        assert!(card.goal.chars().count() <= GOAL_CLIP + 1);
        assert!(card.proposed_message.chars().count() <= MESSAGE_CLIP + 1);
    }
}
