#![allow(dead_code)]
//! One restart checkpoint per active surface task, inside the existing encrypted ledger.
use super::*;
use sha2::{Digest, Sha256};
use std::sync::Arc;
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Position {
    plan: String,
    pub(super) count: usize,
    pub(crate) verified: usize,
    pub(crate) uncertain: bool,
    revision: u64,
}
pub(crate) struct Lease {
    vault: Arc<Mutex<Option<Vault>>>,
    owner: String,
    conversation: String,
    pub(crate) task: String,
    position: Mutex<Position>,
}
const ERROR: &str =
    "Form checkpoint no longer matches. Reconcile the current page and task before continuing.";
impl Lease {
    pub(crate) fn bind(
        vault: Arc<Mutex<Option<Vault>>>,
        conversation: &str,
        goal: &str,
        plan: &str,
        count: usize,
    ) -> Result<Self, String> {
        if conversation.trim().is_empty() || goal.trim().is_empty() || !(1..=16).contains(&count) {
            return Err(ERROR.into());
        }
        let mut locked = vault.lock().map_err(|_| ERROR)?;
        let v = locked.as_mut().ok_or(ERROR)?;
        let _txn = transaction(v)?;
        let mut ledger = load_ledger(v)?;
        if warning(&ledger, conversation).is_some() {
            return Err(HOLD.into());
        }
        let owner = ledger.vault_id.clone();
        let digest = format!("{:x}", Sha256::digest(plan.as_bytes()));
        let label = clip(&redact_goal_text(goal), GOAL_CLIP);
        let current = ledger.tasks.iter().rposition(|t| {
            t.conversation_id == conversation
                && t.surface
                && matches!(
                    t.status,
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                )
        });
        let now = chrono::Utc::now().to_rfc3339();
        let i = if let Some(i) = current.filter(|&i| ledger.tasks[i].goal == label) {
            i
        } else {
            if ledger.tasks.iter().any(|t| {
                t.conversation_id == conversation
                    && t.form08.as_ref().is_some_and(|p| p.uncertain)
                    && matches!(
                        t.status,
                        ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                    )
            }) {
                return Err(ERROR.into());
            }
            if ledger.tasks.len() >= MAX_TASKS
                && ledger.tasks.iter().all(|t| {
                    matches!(
                        t.status,
                        ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                    )
                })
            {
                return Err(ERROR.into());
            }
            ledger.tasks.push(ActiveTask {
                id: format!("task-{}", uuid::Uuid::new_v4()),
                status: ActiveTaskStatus::Active,
                goal: label,
                conversation_id: conversation.into(),
                artifact: None,
                document_job: None,
                surface: true,
                full_access: true,
                created_at: now.clone(),
                updated_at: now.clone(),
                form08: None,
            });
            evict_completed_first(&mut ledger.tasks);
            ledger.tasks.len() - 1
        };
        let t = &mut ledger.tasks[i];
        let task = t.id.clone();
        let p = t.form08.get_or_insert(Position {
            plan: digest.clone(),
            count,
            verified: 0,
            uncertain: false,
            revision: 0,
        });
        if p.plan != digest
            || p.count != count
            || p.verified > count
            || (p.verified == count && p.uncertain)
        {
            return Err(ERROR.into());
        }
        p.revision = p.revision.checked_add(1).ok_or(ERROR)?;
        let pos = p.clone();
        t.status = ActiveTaskStatus::Active;
        t.updated_at = now.clone();
        ledger.updated_at = now;
        save_ledger(v, &ledger)?;
        drop(locked);
        Ok(Self {
            vault,
            owner,
            conversation: conversation.to_string(),
            task,
            position: Mutex::new(pos),
        })
    }
    pub(crate) fn progress(&self) -> (usize, bool) {
        let p = self.position.lock().unwrap();
        (p.verified, p.uncertain)
    }
    // Write intent before dispatch; only a subsequent verified read can clear it.
    pub(crate) fn update(&self, n: usize, pending: bool, verdict: Option<&str>) -> bool {
        let Ok(mut pos) = self.position.lock() else {
            return false;
        };
        let Ok(mut lock) = self.vault.lock() else {
            return false;
        };
        let Some(v) = lock.as_mut() else { return false };
        let Ok(_txn) = transaction(v) else {
            return false;
        };
        let Ok(mut l) = load_ledger(v) else {
            return false;
        };
        if l.vault_id != self.owner || warning(&l, &self.conversation).is_some() {
            return false;
        }
        let Some(t) = l.tasks.iter_mut().find(|t| {
            t.id == self.task
                && t.conversation_id == self.conversation
                && t.surface
                && t.status == ActiveTaskStatus::Active
        }) else {
            return false;
        };
        if t.form08.as_ref() != Some(&*pos) {
            return false;
        }
        let mut next = pos.clone();
        match verdict {
            Some("verified") if !pos.uncertain && pos.verified == pos.count => {
                t.status = ActiveTaskStatus::Completed
            }
            Some("held") => t.status = ActiveTaskStatus::Interrupted,
            Some(_) => return false,
            None if pending && !pos.uncertain && n == pos.verified && n < pos.count => {
                next.uncertain = true
            }
            None if !pending && pos.uncertain && n == pos.verified + 1 && n <= pos.count => {
                next.verified = n;
                next.uncertain = false
            }
            _ => return false,
        }
        let Some(revision) = next.revision.checked_add(1) else {
            return false;
        };
        next.revision = revision;
        let now = chrono::Utc::now().to_rfc3339();
        t.form08 = Some(next.clone());
        t.updated_at = now.clone();
        l.updated_at = now;
        if save_ledger(v, &l).is_err() {
            return false;
        }
        *pos = next;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_receipt_survives_stale_worker_profile_change_and_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let seed = uuid::Uuid::new_v4();
        Vault::create(&root, seed.as_bytes()).unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(seed.as_bytes()).unwrap();
            v
        };
        let shared = Arc::new(Mutex::new(Some(open())));
        let bind = |p: &str| {
            Lease::bind(
                shared.clone(),
                "thread",
                "Fill this form using my saved details",
                p,
                2,
            )
        };
        let first = bind("a").unwrap();
        assert!(first.update(0, true, None));
        assert!(!first.update(0, false, Some("verified")));
        assert!(first.update(1, false, None));
        assert!(first.update(1, true, None));
        *shared.lock().unwrap() = None;
        assert!(!first.update(2, false, None));
        *shared.lock().unwrap() = Some(open());
        assert!(bind("b").is_err());
        let second = bind("a").unwrap();
        assert_eq!(second.task, first.task);
        assert_eq!(second.progress(), (1, true));
        assert!(!first.update(2, false, None));
        assert!(!second.update(1, true, None));
        assert!(second.update(2, false, None));
        assert!(second.update(0, false, Some("verified")));
        assert!(!second.update(0, false, Some("verified")));
        assert!(super::super::status_report(&shared, "thread").contains("2/2"));
    }
}

// A conversation fence, not a queue. No payload or replayable arguments are
// retained. The volatile ticket dies with the dispatcher; persisted intents
// cannot be promoted by a later worker guessing the same arguments.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Intent {
    pub(super) conversation: String,
    nonce: String,
    tool: String,
    digest: Option<String>,
    // Invalidate live readback even when interruption leaves an empty snapshot.
    #[serde(default)]
    interrupted: bool,
    // Evidence about the destination, NOT evidence of which worker wrote it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transition: Option<Transition>,
}
// Only the live, exact ticket can create one of these. Reconciled disk
// observations are a separate record type and never imply dispatch.
pub(super) const MAX_ACTION_RECEIPTS: usize = 128;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
enum ExactOutcome {
    NotDispatched,
    VerifiedComplete,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct ActionReceipt {
    conversation: String,
    nonce: String,
    tool: String,
    arguments: String,
    task: [u8; 32],
    outcome: ExactOutcome,
}

pub(super) fn receipt_capacity(ledger: &ActiveTaskLedger, bytes: usize, max: usize) -> bool {
    let mut reserved = bytes.saturating_add(32); // new field and separators
    let mut count = ledger.action_receipts09.len();
    for intent in &ledger.pending09 {
        if let Some(arguments) = &intent.digest {
            let slot = ActionReceipt {
                conversation: intent.conversation.clone(),
                nonce: intent.nonce.clone(),
                tool: intent.tool.clone(),
                arguments: arguments.clone(),
                task: [u8::MAX; 32],
                outcome: ExactOutcome::VerifiedComplete, // longest variant
            };
            let Ok(encoded) = serde_json::to_vec(&slot) else {
                return false;
            };
            reserved = reserved.saturating_add(encoded.len() + 1);
            count += 1;
        }
    }
    count <= MAX_ACTION_RECEIPTS
        && if count == ledger.action_receipts09.len() {
            bytes <= max
        } else {
            reserved <= max
        }
}

pub(crate) struct Ticket {
    owner: String,
    intent: Intent,
    task_snapshot: [u8; 32],
    _worker: Arc<std::fs::File>,
}

enum SharedWorker<'a> {
    None(std::marker::PhantomData<&'a ()>),
    #[cfg(feature = "smartbridge")]
    Sb23(&'a CloudFirstWorker),
}

#[cfg(feature = "smartbridge")]
pub(crate) type Sb23Worker = Arc<CloudFirstWorker>;
#[cfg(not(feature = "smartbridge"))]
pub(crate) type Sb23Worker = ();

pub(crate) fn reserve_progress(
    vault: &Mutex<Option<Vault>>, conversation: &str, tool: &str, args: &Json,
    worker: Option<&Sb23Worker>, guarded: bool, roots: &[RootedFs],
) -> Result<Option<Ticket>, &'static str> {
    #[cfg(feature = "smartbridge")]
    if let Some(worker) = worker {
        return Ticket::reserve_with_worker(vault, conversation, tool, args, roots, worker);
    }
    #[cfg(not(feature = "smartbridge"))]
    let _ = worker;
    Ticket::reserve(vault, conversation, tool, args, guarded, roots)
}

pub(crate) const HOLD: &str = "Write or input outcome uncertain. Do not repeat it. Inspect the destination manually before explicitly abandoning this task.";
pub(super) fn warning(ledger: &ActiveTaskLedger, conversation: &str) -> Option<String> {
    ledger
        .pending09
        .iter()
        .find(|p| p.conversation == conversation)
        .map(|p| {
            let evidence = p.observed_at.as_ref().map_or(String::new(), |at| {
                format!("Destination matched at {at}; execution not attributed. ")
            });
            format!("Active task ledger: {} — {evidence}{HOLD}", p.tool)
        })
}
fn disk(tool: &str) -> bool {
    matches!(
        tool,
        "fs.write" | "doc.create" | "fs.copy" | "fs.mkdir" | "workspace.patch"
    )
}
pub(crate) fn covered(tool: &str, action: &str, writes: bool, inputs: bool) -> bool {
    (writes && disk(tool))
        || (inputs
            && match tool {
                "computer.act" => matches!(
                    action,
                    "click"
                        | "click_text"
                        | "double_click"
                        | "drag"
                        | "type_text"
                        | "press_key"
                        | "scroll"
                        | "recover_obstruction"
                ),
                "browser.act" => matches!(action, "click" | "type" | "scroll"),
                _ => false,
            })
}
// A nonce distinguishes reservations, not edits to the standing task while a
// worker is away. Include the empty (pre-capture) case and ignore other chats.
fn snapshot(ledger: &ActiveTaskLedger, conversation: &str) -> Result<[u8; 32], &'static str> {
    let open: Vec<_> = ledger
        .tasks
        .iter()
        .filter(|t| {
            t.conversation_id == conversation
                && matches!(
                    t.status,
                    ActiveTaskStatus::Active | ActiveTaskStatus::Interrupted
                )
        })
        .collect();
    if open
        .iter()
        .any(|t| t.form08.as_ref().is_some_and(|p| p.uncertain))
    {
        return Err(HOLD);
    }
    Ok(Sha256::digest(serde_json::to_vec(&open).map_err(|_| HOLD)?).into())
}

// Carry a valid binding through the host's own Active -> Interrupted status
// edit only. A changed goal, new task, progress update or stale binding can
// never be adopted by a recovery attempt. The live ticket remains stale.
pub(super) fn interrupt(l: &mut ActiveTaskLedger, c: &str) -> usize {
    let previous = snapshot(l, c);
    let n = mark_interrupted_into(&mut l.tasks, c);
    let after = snapshot(l, c);
    for intent in l.pending09.iter_mut().filter(|p| p.conversation == c) {
        intent.interrupted = true;
        if let (Ok(before), Ok(after), Some(w)) = (previous, after, intent.transition.as_mut()) {
            if w.task == before {
                w.task = after;
            }
        }
    }
    n
}

fn sole_intent<'a>(
    ledger: &'a ActiveTaskLedger,
    conversation: &str,
) -> Result<&'a Intent, &'static str> {
    let mut found = ledger
        .pending09
        .iter()
        .filter(|p| p.conversation == conversation);
    let first = found.next().ok_or(HOLD)?;
    if found.next().is_some() {
        return Err(HOLD);
    }
    Ok(first)
}

// Read-only evidence on a *refused* retry. Never mint a replacement ticket,
// remove a fence, or trust a relative path after its workspace may have changed.
// The host must use existing grants only, no approval hook or tool execution.
pub(crate) fn observe_held(
    vault: &Mutex<Option<Vault>>,
    conversation: &str,
    tool: &str,
    args: &inbharat_harness_core::Value,
    check: impl FnOnce(&str, Option<&str>) -> bool,
) -> Result<(), &'static str> {
    use inbharat_harness_core::Value;
    let fields = args.as_object().ok_or(HOLD)?;
    let text = |key: &str| fields.get(key).and_then(Value::as_str).ok_or(HOLD);
    let (path, expected) = match tool {
        "fs.mkdir" => (text("path")?, None),
        "fs.write" => (text("path")?, Some(text("content")?)),
        "doc.create" => {
            let path = text("filename")?;
            if !matches!(fields.get("append"), None | Some(Value::Bool(false)))
                || fields.contains_key("format") && !matches!(text("format")?, "txt" | "md")
                || !matches!(
                    path.rsplit_once('.')
                        .map(|(_, ext)| ext.to_ascii_lowercase())
                        .as_deref(),
                    Some("md" | "txt")
                )
            {
                return Err(HOLD);
            }
            (path, Some(text("content")?))
        }
        // Suffixes, rendered documents and comparison with a mutable copy
        // source cannot establish the exact intended destination bytes.
        _ => return Err(HOLD),
    };
    if !std::path::Path::new(path).is_absolute() {
        return Err(HOLD);
    }
    let digest = format!("{:x}", Sha256::digest(args.to_canonical_json().as_bytes()));
    let (owner, original) = {
        let mut guard = vault.lock().map_err(|_| HOLD)?;
        let v = guard.as_mut().ok_or(HOLD)?;
        let _guard = worker(v, conversation)?;
        let ledger = load_ledger(v).map_err(|_| HOLD)?;
        let intent = sole_intent(&ledger, conversation)?;
        if intent.tool != tool || intent.digest.as_ref() != Some(&digest) {
            return Err(HOLD);
        }
        (ledger.vault_id.clone(), intent.clone())
    };
    if !check(path, expected) {
        return Err(HOLD);
    }
    let now = chrono::Utc::now().to_rfc3339();
    let mut guard = vault.lock().map_err(|_| HOLD)?;
    let v = guard.as_mut().ok_or(HOLD)?;
    let _guard = worker(v, conversation)?;
    let _txn = transaction(v)?;
    let mut ledger = load_ledger(v).map_err(|_| HOLD)?;
    if ledger.vault_id != owner || sole_intent(&ledger, conversation)? != &original {
        return Err(HOLD);
    }
    ledger
        .pending09
        .iter_mut()
        .find(|p| **p == original)
        .ok_or(HOLD)?
        .observed_at = Some(now.clone());
    ledger.updated_at = now;
    save_ledger(v, &ledger).map_err(|_| HOLD)
}

use inbharat_harness_core::{RootedFs, Value as Json};
use std::path::{Path, PathBuf};

// Only the selected absolute text lane can generate a recovery witness. No
// contents or replayable arguments. Paths live only in the encrypted ledger.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
enum Baseline {
    Absent,
    Digest(String),
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Transition {
    path: PathBuf,
    root_hash: String,
    before: Baseline,
    expected: String,
    task: [u8; 32],
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Reconciled {
    pub(super) conversation: String,
    nonce: String,
    tool: String,
    at: String,
    effect: String,
    arguments: String,
}
const RECOVERED: &str = "Interrupted destination independently matched the exact requested bytes after a different or absent baseline. Reconciliation dispatched no action. Do not repeat the write. This is not proof of authorship or whole-task completion.";
const DUPLICATE: &str = "This destination and content were already reconciled. No action dispatched. Inspect current state; do not repeat the write.";
pub(super) fn receipt(l: &ActiveTaskLedger, c: &str) -> Option<String> {
    l.reconciled09
        .iter()
        .rev()
        .find(|r| r.conversation == c)
        .map(|r| format!("Active task ledger: {} at {} — {RECOVERED}", r.tool, r.at))
}
// The lock belongs to the dispatcher, not to the unlocked Vault handle. A
// relock, second host, timeout or cancellation is NOT worker quiescence.
// Never unlink the lock inode. Bound to 256 empty stripes per Vault; a
// collision can only deny concurrent work, never confer authority.
fn worker(v: &Vault, c: &str) -> Result<Arc<std::fs::File>, &'static str> {
    let stripe = Sha256::digest(c.as_bytes())[0];
    lock_file(v, &format!("dispatch09-{stripe:02x}.lock"), false).map(Arc::new)
}
// The singleton ledger is shared across conversations. Serialise its
// read-modify-write transactions even across independent desktop handles.
// No OS transaction lock spans tool execution; acquisition never blocks.
pub(crate) fn transaction(v: &Vault) -> Result<std::fs::File, &'static str> {
    lock_file(v, "active-task09.lock", false)
}
// Legacy outcome writers must wait rather than silently dropping an outcome
// on contention with the native entry callback. Entry itself never waits.
// Like `transaction`, acquire only after obtaining this handle's Vault mutex.
pub(crate) fn legacy_outcome_transaction(v: &Vault) -> Result<std::fs::File, &'static str> {
    lock_file(v, "active-task09.lock", true)
}
fn lock_file(v: &Vault, name: &str, wait: bool) -> Result<std::fs::File, &'static str> {
    if !v.is_unlocked() {
        return Err(HOLD);
    }
    let dir = v.vault_root().join("VAULT/locks");
    if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return Err(HOLD);
    }
    let path = dir.join(name);
    if path.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err(HOLD);
    }
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(|_| HOLD)?;
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(HOLD);
    }
    if wait { f.lock().map_err(|_| HOLD)?; } else { f.try_lock().map_err(|_| HOLD)?; }
    Ok(f)
}
// Separate from the ticket stripe: an invocation may perform several
// journaled actions while it keeps ownership of its action-to-record window.
#[cfg(feature = "smartbridge")]
fn local_effect_window_file(v: &Vault, conversation: &str) -> Result<std::fs::File, &'static str> {
    let stripe = Sha256::digest(conversation.as_bytes())[0];
    lock_file(v, &format!("local-effect-window09-{stripe:02x}.lock"), false)
}

/// Review-only producer hook. The caller must keep this lease from before
/// its first possible action through final effect recording. Existing Local
/// entry points have not been migrated; absence of this lock is not proof
/// that every legacy native action is quiescent.
#[cfg(feature = "smartbridge")]
#[allow(dead_code)]
pub(crate) struct LocalEffectWindow(std::fs::File);
#[cfg(feature = "smartbridge")]
#[allow(dead_code)]
pub(crate) fn begin_local_effect_window(
    vault: &Mutex<Option<Vault>>, conversation: &str,
) -> Result<LocalEffectWindow, &'static str> {
    if conversation.is_empty() || conversation.len() > 128 { return Err(HOLD); }
    let slot = vault.lock().map_err(|_| HOLD)?;
    let v = slot.as_ref().ok_or(HOLD)?;
    Ok(LocalEffectWindow(local_effect_window_file(v, conversation)?))
}

/// Retains worker exclusion for participating local action dispatchers.
/// This is not coverage for tools that do not use this journal.
#[cfg(feature = "smartbridge")]
pub(crate) fn sb23_task_matches(v:&mut Vault, conversation:&str, expected:&str)->Result<bool,String>{
    let l=load_ledger(v)?;
    let task=super::current_task_for_conversation(&l.tasks,conversation)
        .filter(|t| t.conversation_id==conversation);
    Ok(match task {
        Some(task)=>task.id==expected,
        None=>expected==format!("conversation:{conversation}"),
    })
}
#[cfg(feature = "smartbridge")]
pub(crate) struct CloudFirstWorker {
    _worker: Arc<std::fs::File>,
    _effect_window: std::fs::File,
    conversation: String,
    owner: String,
    root: std::path::PathBuf,
}

/// Acquire in the same order as Ticket::reserve: Vault handle (caller),
/// per-conversation worker, then transaction. Keep the worker alive in the
/// sealed reservation; release the transaction before any future HTTP.
#[cfg(feature = "smartbridge")]
pub(crate) fn reserve_cloud_first_with_effect_inventory<T>(
    v: &mut Vault,
    conversation: &str,
    reserve: impl FnOnce(&mut Vault) -> Result<T, String>,
) -> Result<(T, CloudFirstWorker), String> {
    if conversation.is_empty() || conversation.len() > 128 {
        return Err(HOLD.into());
    }
    let worker = CloudFirstWorker { _effect_window: local_effect_window_file(v, conversation)?,
        _worker: worker(v, conversation)?, conversation:conversation.into(),
        owner:v.vault_id().ok_or(HOLD)?.into(), root:v.vault_root().to_path_buf() };
    let value = with_cloud_first_transaction(v, &worker, conversation, reserve)?;
    Ok((value, worker))
}

/// Re-open the transaction at the real entry or settlement boundary, using
/// the conversation worker retained in the sealed reservation.
#[cfg(feature = "smartbridge")]
pub(crate) fn with_cloud_first_transaction<T>(v: &mut Vault, worker: &CloudFirstWorker,
    conversation: &str, operation: impl FnOnce(&mut Vault) -> Result<T, String>) -> Result<T, String> {
    if worker.conversation != conversation || v.vault_id() != Some(worker.owner.as_str())
        || v.vault_root() != worker.root { return Err(HOLD.into()); }
    let _txn = transaction(v)?;
    let ledger = load_ledger(v)?;
    if ledger.pending09.iter().any(|intent| intent.conversation == conversation) {
        eprintln!("sb23 hold: pending09 conversation={conversation}");
        return Err(HOLD.into());
    }
    if ledger.tasks.iter().any(|task| task.conversation_id == conversation
        && task.form08.as_ref().is_some_and(|position| position.uncertain))
    {
        eprintln!("sb23 hold: uncertain_form08 conversation={conversation}");
        return Err(HOLD.into());
    }
    if crate::outcome_ledger::has_open_entries_on_vault(v, conversation)? {
        eprintln!("sb23 hold: open_outcome conversation={conversation}");
        return Err(HOLD.into());
    }
    // The outcome ledger is an additional hold signal, not transactional
    // evidence that older writers or uncovered tools have no effects.
    operation(v)
}

// Keep the same worker exclusion through the final save, including when the
// user abandons an operation for which no task was ever captured.
pub(crate) fn abandon(vault: &Mutex<Option<Vault>>, c: &str) -> Option<usize> {
    let mut guard = vault.lock().ok()?;
    let v = guard.as_mut()?;
    let _guard = worker(v, c).ok()?;
    let _txn = transaction(v).ok()?;
    let mut l = load_ledger(v).ok()?;
    l.pending09.retain(|p| p.conversation != c);
    l.reconciled09.retain(|r| r.conversation != c);
    let n = mark_abandoned_into(&mut l.tasks, c);
    l.updated_at = chrono::Utc::now().to_rfc3339();
    save_ledger(v, &l).ok()?;
    Some(n)
}
fn hash(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn text_args<'a>(tool: &str, args: &'a Json) -> Option<(&'a Path, &'a str)> {
    let o = args.as_object()?;
    let path = Path::new(
        o.get(match tool {
            "doc.create" => "filename",
            "fs.write" => "path",
            _ => return None,
        })?
        .as_str()?,
    );
    Some((path, o.get("content")?.as_str()?))
}
// Never interpret a denial, a missing parent, a dangling symlink, or a
// canonicalization failure as a missing file. Use only already-open grants.
fn inspect(path: &Path, roots: &[RootedFs]) -> Option<(PathBuf, String, Option<String>)> {
    if !path.is_absolute() || path.to_str()?.len() > 4096 {
        return None;
    }
    let parent = path.parent()?;
    let (root, dir) = roots
        .iter()
        .filter_map(|r| Some((r, r.resolve_existing(parent).ok()?)))
        .max_by_key(|(r, _)| r.root().components().count())?;
    if !dir.is_dir() {
        return None;
    }
    let target = dir.join(path.file_name()?);
    if target.to_str()?.len() > 4096 {
        return None;
    }
    let current = match target.symlink_metadata() {
        Ok(m)
            if m.is_file()
                && m.len() <= 2 * 1024 * 1024
                && root.resolve_existing(path).ok()? == target =>
        {
            let bytes = root.read_bytes(path).ok()?;
            if bytes.len() as u64 != m.len()
                || root.resolve_existing(path).ok()? != target
                || !target.symlink_metadata().ok()?.is_file()
            {
                return None;
            }
            Some(hash(&bytes))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => return None,
    };
    Some((target, hash(root.root().to_str()?.as_bytes()), current))
}
fn transition(tool: &str, args: &Json, roots: &[RootedFs], task: [u8; 32]) -> Option<Transition> {
    let (path, content) = text_args(tool, args)?;
    let o = args.as_object()?;
    if content.len() > 2 * 1024 * 1024 || content.is_empty() {
        return None;
    }
    if tool == "doc.create" {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        if !matches!(ext.as_str(), "md" | "txt")
            || !matches!(o.get("append"), None | Some(Json::Bool(false)))
            || o.get("format")
                .is_some_and(|f| f.as_str() != Some(ext.as_str()))
            || content.trim().is_empty()
            || content.len() > 16 * 1024
        {
            return None;
        }
    } else if o.len() != 2 {
        return None;
    }
    let (canonical, root_hash, before) = inspect(path, roots)?;
    let expected = hash(content.as_bytes());
    if before.as_ref() == Some(&expected) {
        return None;
    }
    // Preserve the requested spelling; require the same canonical destination
    // on recovery, not just the same filename under a redirected directory.
    if canonical != path {
        #[cfg(not(windows))]
        return None;
        #[cfg(windows)]
        if canonical
            .to_str()?
            .trim_start_matches(r"\\?\")
            .replace('/', "\\")
            != path
                .to_str()?
                .trim_start_matches(r"\\?\")
                .replace('/', "\\")
        {
            return None;
        }
    }
    Some(Transition {
        path: canonical,
        root_hash,
        before: before.map_or(Baseline::Absent, Baseline::Digest),
        expected,
        task,
    })
}
fn effect(path: &Path, expected: &str) -> String {
    let name = path.to_string_lossy();
    #[cfg(windows)]
    let name = name.to_lowercase();
    hash(format!("{name}\0{expected}").as_bytes())
}
fn already(l: &ActiveTaskLedger, c: &str, tool: &str, args: &Json, roots: &[RootedFs]) -> bool {
    let Some((path, body)) = text_args(tool, args) else {
        return false;
    };
    if !l.reconciled09.iter().any(|r| r.conversation == c) {
        return false;
    }
    let digest = hash(args.to_canonical_json().as_bytes());
    let expected = hash(body.as_bytes());
    let resolved = roots
        .iter()
        .filter_map(|r| {
            r.resolve_existing(path).ok().or_else(|| {
                Some(
                    r.resolve_existing(path.parent()?)
                        .ok()?
                        .join(path.file_name()?),
                )
            })
        })
        .map(|p| effect(&p, &expected))
        .collect::<Vec<_>>();
    l.reconciled09.iter().any(|r| {
        r.conversation == c
            && ((r.tool == tool && r.arguments == digest)
                || r.effect == effect(path, &expected)
                || resolved.contains(&r.effect))
    })
}
// Caller holds both the Vault mutex and the OS worker lease. No grant
// prompts, tool execution, generated "Done" step, or task completion here.
fn reconcile(
    v: &mut Vault,
    l: &mut ActiveTaskLedger,
    c: &str,
    roots: &[RootedFs],
) -> Result<(), &'static str> {
    let p = sole_intent(l, c)?;
    let w = p.transition.as_ref().ok_or(HOLD)?;
    if !matches!(p.tool.as_str(), "fs.write" | "doc.create")
        || w.task != snapshot(l, c)?
        || matches!(&w.before, Baseline::Digest(previous) if previous==&w.expected)
        || l.reconciled09.len() >= MAX_TASKS
    {
        return Err(HOLD);
    }
    let (path, root, current) = inspect(&w.path, roots).ok_or(HOLD)?;
    if path != w.path || root != w.root_hash || current.as_ref() != Some(&w.expected) {
        return Err(HOLD);
    }
    let now = chrono::Utc::now().to_rfc3339();
    let receipt = Reconciled {
        conversation: c.into(),
        nonce: p.nonce.clone(),
        tool: p.tool.clone(),
        at: now.clone(),
        effect: effect(&w.path, &w.expected),
        arguments: p.digest.clone().ok_or(HOLD)?,
    };
    l.pending09.retain(|p| p.conversation != c);
    l.reconciled09.push(receipt);
    l.updated_at = now;
    save_ledger(v, l).map_err(|_| HOLD)
}

impl Ticket {
    pub(crate) fn begin(
        vault: &Mutex<Option<Vault>>,
        conversation: &str,
        tool: &str,
        args: &inbharat_harness_core::Value,
    ) -> Result<Self, &'static str> {
        Self::reserve(vault, conversation, tool, args, true, &[])?.ok_or(HOLD)
    }
    pub(crate) fn reserve(
        vault: &Mutex<Option<Vault>>,
        conversation: &str,
        tool: &str,
        args: &Json,
        guarded: bool,
        roots: &[RootedFs],
    ) -> Result<Option<Self>, &'static str> {
        Self::reserve_inner(vault, conversation, tool, args, guarded, roots, SharedWorker::None(std::marker::PhantomData))
    }

    /// Reuse the exact SB23 worker lease instead of trying to flock the same
    /// conversation twice. The ticket still performs its normal transaction,
    /// duplicate, readback and receipt checks.
    #[cfg(feature = "smartbridge")]
    pub(crate) fn reserve_with_worker(
        vault: &Mutex<Option<Vault>>,
        conversation: &str,
        tool: &str,
        args: &Json,
        roots: &[RootedFs],
        worker: &CloudFirstWorker,
    ) -> Result<Option<Self>, &'static str> {
        Self::reserve_inner(vault, conversation, tool, args, true, roots, SharedWorker::Sb23(worker))
    }

    fn reserve_inner(
        vault: &Mutex<Option<Vault>>,
        conversation: &str,
        tool: &str,
        args: &Json,
        guarded: bool,
        roots: &[RootedFs],
        shared_worker: SharedWorker<'_>,
    ) -> Result<Option<Self>, &'static str> {
        let action = args
            .as_object()
            .and_then(|o| o.get("action"))
            .and_then(inbharat_harness_core::Value::as_str)
            .unwrap_or("");
        if conversation.trim().is_empty()
            || conversation.len() > 512
            || !covered(tool, action, true, true)
        {
            return Err(HOLD);
        }
        let mut guard = vault.lock().map_err(|_| HOLD)?;
        let v = guard.as_mut().ok_or(HOLD)?;
        let lease = match shared_worker {
            #[cfg(feature = "smartbridge")]
            SharedWorker::Sb23(shared) => {
                if shared.conversation != conversation || shared.owner != v.vault_id().ok_or(HOLD)? || shared.root != v.vault_root() { return Err(HOLD); }
                Some(shared._worker.clone())
            }
            SharedWorker::None(_) if guarded => Some(worker(v, conversation)?),
            SharedWorker::None(_) => None,
        };
        let _txn = guarded.then(|| transaction(v)).transpose()?;
        let mut ledger = load_ledger(v).map_err(|_| HOLD)?;
        if warning(&ledger, conversation).is_some() {
            let _guard = if lease.is_none() {
                let lock = worker(v, conversation)?;
                let txn = transaction(v)?;
                ledger = load_ledger(v).map_err(|_| HOLD)?;
                Some((lock, txn))
            } else {
                None
            };
            reconcile(v, &mut ledger, conversation, roots)?;
            return Err(RECOVERED);
        }
        let task_snapshot = snapshot(&ledger, conversation)?;
        let digest = disk(tool).then(|| hash(args.to_canonical_json().as_bytes()));
        if digest.as_ref().is_some_and(|digest| {
            ledger.action_receipts09.iter().any(|r| {
                r.conversation == conversation
                    && r.tool == tool
                    && &r.arguments == digest
                    && r.outcome == ExactOutcome::VerifiedComplete
            })
        }) {
            return Err("This exact operation already has a verified receipt in this conversation. No action dispatched.");
        }
        if already(&ledger, conversation, tool, args, roots) {
            return Err(DUPLICATE);
        }
        if !guarded {
            return Ok(None);
        }
        if ledger.pending09.len() >= MAX_TASKS {
            return Err(HOLD);
        }
        let worker = lease.ok_or(HOLD)?;
        let intent = Intent {
            interrupted: false,
            observed_at: None,
            transition: transition(tool, args, roots, task_snapshot),
            conversation: conversation.into(),
            nonce: uuid::Uuid::new_v4().to_string(),
            tool: tool.into(),
            digest,
        };
        ledger.pending09.push(intent.clone());
        ledger.updated_at = chrono::Utc::now().to_rfc3339();
        let bytes = serde_json::to_vec(&ledger).map_err(|_| HOLD)?.len();
        if !receipt_capacity(&ledger, bytes, RECORD_MAX_BYTES) {
            return Err("Action receipt ledger full; no dispatch. Existing receipts retained.");
        }
        save_ledger(v, &ledger).map_err(|_| HOLD)?;
        let readback = load_ledger(v).map_err(|_| HOLD)?;
        if readback.vault_id != ledger.vault_id || sole_intent(&readback, conversation)? != &intent
        {
            return Err(HOLD);
        }
        Ok(Some(Self {
            owner: ledger.vault_id,
            task_snapshot,
            intent,
            _worker: worker,
        }))
    }
    pub(crate) fn needs_readback(&self) -> bool {
        self.intent.digest.is_some()
    }
    // Called exclusively after the dispatcher verifier accepted this exact write.
    pub(crate) fn after_readback(
        self,
        vault: &Mutex<Option<Vault>>,
        tool: &str,
        args: &inbharat_harness_core::Value,
    ) -> Result<(), &'static str> {
        self.finish_exact(vault, tool, args, ExactOutcome::VerifiedComplete)
    }

    // Only the dispatcher may call this, on its pre-execute cancellation
    // branch. Errors returned by the executor do not prove non-dispatch.
    pub(crate) fn cancelled_before_dispatch(
        self,
        vault: &Mutex<Option<Vault>>,
        tool: &str,
        args: &Json,
    ) -> Result<(), &'static str> {
        self.finish_exact(vault, tool, args, ExactOutcome::NotDispatched)
    }

    fn finish_exact(
        self,
        vault: &Mutex<Option<Vault>>,
        tool: &str,
        args: &Json,
        outcome: ExactOutcome,
    ) -> Result<(), &'static str> {
        self.finish_with_save(vault, tool, args, outcome, save_ledger)
    }

    fn finish_with_save(
        self,
        vault: &Mutex<Option<Vault>>,
        tool: &str,
        args: &Json,
        outcome: ExactOutcome,
        save: impl FnOnce(&mut Vault, &ActiveTaskLedger) -> Result<(), String>,
    ) -> Result<(), &'static str> {
        if !disk(tool)
            || self.intent.tool != tool
            || self.intent.digest
                != Some(format!(
                    "{:x}",
                    Sha256::digest(args.to_canonical_json().as_bytes())
                ))
        {
            return Err(HOLD);
        }
        let mut guard = vault.lock().map_err(|_| HOLD)?;
        let v = guard.as_mut().ok_or(HOLD)?;
        let _txn = transaction(v)?;
        let mut ledger = load_ledger(v).map_err(|_| HOLD)?;
        if ledger.vault_id != self.owner
            || snapshot(&ledger, &self.intent.conversation)? != self.task_snapshot
            || sole_intent(&ledger, &self.intent.conversation)? != &self.intent
        {
            return Err(HOLD);
        }
        let index = ledger
            .pending09
            .iter()
            .position(|p| p == &self.intent)
            .ok_or(HOLD)?;
        let receipt = ActionReceipt {
            conversation: self.intent.conversation.clone(),
            nonce: self.intent.nonce.clone(),
            tool: tool.into(),
            arguments: self.intent.digest.clone().ok_or(HOLD)?,
            task: self.task_snapshot,
            outcome,
        };
        if ledger
            .action_receipts09
            .iter()
            .any(|old| old.nonce == receipt.nonce)
        {
            return Err(HOLD);
        }
        // Publish neither a separate "done" record nor an intermediate
        // ledger with neither claim nor receipt. An error still holds live.
        ledger.schema = ACTION_RECEIPT_SCHEMA;
        ledger.pending09.remove(index);
        ledger.action_receipts09.push(receipt.clone());
        ledger.updated_at = chrono::Utc::now().to_rfc3339();
        save(v, &ledger).map_err(|_| HOLD)?;
        let readback = load_ledger(v).map_err(|_| HOLD)?;
        if !readback.action_receipts09.contains(&receipt)
            || readback.pending09.iter().any(|p| p.nonce == receipt.nonce)
        {
            return Err(HOLD);
        }
        Ok(())
    }
}
#[cfg(test)]
mod journal09_tests {
    use super::*;
    use inbharat_harness_core::Value;
    #[test]
    fn journal_fences_before_capture_survives_restart_and_rejects_stale_receipts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let seed = uuid::Uuid::new_v4();
        Vault::create(&root, seed.as_bytes()).unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(seed.as_bytes()).unwrap();
            v
        };
        let vault = Mutex::new(Some(open()));
        let args = Value::Object(
            [
                ("content".into(), Value::String("private body".into())),
                ("append".into(), Value::Bool(true)),
            ]
            .into_iter()
            .collect(),
        );
        let start = || Ticket::begin(&vault, "thread", "doc.create", &args);
        let stale = start().unwrap();
        *vault.lock().unwrap() = None;
        assert!(start().is_err());
        *vault.lock().unwrap() = Some(open());
        assert!(start().is_err());
        assert!(Ticket::begin(&vault, "thread", "fs.write", &args).is_err());
        assert!(status_report(&vault, "thread").contains(HOLD));
        assert!(continuation_leg(&vault, "thread").contains(HOLD));
        assert!(!status_report(&vault, "other").contains(HOLD));
        let other = Ticket::begin(&vault, "other", "fs.write", &args).unwrap();
        assert!(other
            .after_readback(&vault, "fs.write", &Value::Bool(false))
            .is_err());
        mark_abandoned(&vault, "thread");
        assert!(start().is_err(), "live worker still owns the fence");
        // Simulate a superseded nonce independently of worker exclusion.
        with_ledger(&vault, |l| {
            l.pending09
                .iter_mut()
                .find(|p| p.conversation == "thread")
                .unwrap()
                .nonce = uuid::Uuid::new_v4().to_string();
            1
        });
        assert!(stale.after_readback(&vault, "doc.create", &args).is_err());
        mark_abandoned(&vault, "thread");
        let fresh = start().unwrap();
        assert!(start().is_err());
        fresh.after_readback(&vault, "doc.create", &args).unwrap();
        assert!(!status_report(&vault, "thread").contains(HOLD));
        assert!(status_report(&vault, "other").contains(HOLD));
        let ledger = load_ledger(vault.lock().unwrap().as_mut().unwrap()).unwrap();
        assert!(!serde_json::to_string(&ledger)
            .unwrap()
            .contains("private body"));
    }
    #[test]
    fn receipt09_replace_exact_claim_and_survive_reopen() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("vault");
        let seed = b"receipt-local-fixture";
        Vault::create(&root, seed).unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(seed).unwrap();
            v
        };
        let cell = Mutex::new(Some(open()));
        let a = Value::Object(
            [("content".into(), Value::String("fixture bytes".into()))]
                .into_iter()
                .collect(),
        );
        let start = |thread| Ticket::begin(&cell, thread, "fs.write", &a);
        let live = start("live").unwrap();
        let live_nonce = live.intent.nonce.clone();
        assert!(start("live").is_err()); // a second dispatcher cannot enter
        let cancel = start("cancel").unwrap();
        cancel
            .cancelled_before_dispatch(&cell, "fs.write", &a)
            .unwrap();
        let no_proof = start("stopped").unwrap();
        drop(no_proof); // interruption without dispatcher certification
        let file = d.path().join("local-result");
        let fixture_fs = RootedFs::new(d.path()).unwrap();
        fixture_fs
            .write_text_atomic(&file, "fixture bytes")
            .unwrap();
        assert_eq!(fixture_fs.read_text(&file).unwrap(), "fixture bytes");
        live.after_readback(&cell, "fs.write", &a).unwrap();
        *cell.lock().unwrap() = Some(open());
        let l = load_ledger(cell.lock().unwrap().as_mut().unwrap()).unwrap();
        assert_eq!(l.schema, ACTION_RECEIPT_SCHEMA);
        assert_eq!(l.action_receipts09.len(), 2);
        assert!(l
            .action_receipts09
            .iter()
            .any(|r| r.nonce == live_nonce && r.outcome == ExactOutcome::VerifiedComplete));
        assert!(l
            .action_receipts09
            .iter()
            .any(|r| r.conversation == "cancel" && r.outcome == ExactOutcome::NotDispatched));
        assert_eq!(sole_intent(&l, "stopped").unwrap().conversation, "stopped");
        assert!(start("stopped").is_err());
        assert!(sole_intent(&l, "live").is_err());
        assert!(sole_intent(&l, "cancel").is_err());
        assert!(start("live")
            .err()
            .unwrap()
            .contains("already has a verified receipt"));
        assert!(start("cancel").is_ok());
        assert!(!serde_json::to_string(&l).unwrap().contains("fixture bytes"));
    }

    #[test]
    fn receipt09_save_errors_before_and_after_promotion() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("vault");
        let seed = b"receipt-save-fixture";
        Vault::create(&root, seed).unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(seed).unwrap();
            v
        };
        let cell = Mutex::new(Some(open()));
        let a = Value::Object(std::collections::BTreeMap::new());
        let open_ticket = |thread| Ticket::begin(&cell, thread, "fs.write", &a);
        let staged = root
            .join("VAULT/records")
            .join(format!("{ACTIVE_TASK_RECORD_ID}.enc.tmp"));
        std::fs::create_dir(&staged).unwrap();
        assert!(open_ticket("failed-claim").is_err()); // no dispatcher ticket returned
        std::fs::remove_dir(&staged).unwrap();
        *cell.lock().unwrap() = Some(open());
        assert!(sole_intent(
            &load_ledger(cell.lock().unwrap().as_mut().unwrap()).unwrap(),
            "failed-claim"
        )
        .is_err());
        let before = open_ticket("before-error").unwrap();
        std::fs::create_dir(&staged).unwrap(); // real Vault failure before rename
        assert_eq!(before.after_readback(&cell, "fs.write", &a), Err(HOLD));
        std::fs::remove_dir(&staged).unwrap();
        *cell.lock().unwrap() = Some(open());
        assert!(open_ticket("before-error").is_err());
        let after = open_ticket("after-error").unwrap();
        let nonce = after.intent.nonce.clone();
        assert_eq!(
            after.finish_with_save(
                &cell,
                "fs.write",
                &a,
                ExactOutcome::VerifiedComplete,
                |v, l| {
                    use unoone_vault_core::journal::{Journal, JournalOperation};
                    let journal = Journal::new(v.vault_root());
                    journal
                        .begin_transaction(vec![JournalOperation::Write {
                            record_id: ACTIVE_TASK_RECORD_ID.into(),
                            relative_path: format!(
                                "VAULT/records/{ACTIVE_TASK_RECORD_ID}.enc.json"
                            ),
                        }])
                        .map_err(|e| e.to_string())?;
                    // Model the actual restart shape (promoted envelope + pending
                    // journal entry). The separate successful save writes the
                    // envelope; the injected error is not a Windows I/O fault.
                    save_ledger(v, l)?;
                    Err("injected lost save acknowledgement".into())
                }
            ),
            Err(HOLD)
        );
        *cell.lock().unwrap() = Some(open());
        let l = load_ledger(cell.lock().unwrap().as_mut().unwrap()).unwrap();
        assert!(l
            .action_receipts09
            .iter()
            .any(|r| r.nonce == nonce && r.outcome == ExactOutcome::VerifiedComplete));
        assert!(sole_intent(&l, "after-error").is_err());
        assert!(sole_intent(&l, "before-error").is_ok());
        assert!(open_ticket("after-error")
            .err()
            .unwrap()
            .contains("already has a verified receipt"));
    }

    #[test]
    fn journal_input_has_no_success_transition_or_payload() {
        assert!(!covered("fs.write", "", false, false));
        assert!(!covered("browser.act", "fill_form", true, true));
        assert!(!covered("browser.act", "inspect_interactive", true, true));
        assert!(covered("computer.act", "press_key", false, true));
        assert!(covered("browser.act", "click", false, true));
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let seed = uuid::Uuid::new_v4();
        Vault::create(&root, seed.as_bytes()).unwrap();
        let mut v = Vault::open(&root).unwrap();
        v.unlock(seed.as_bytes()).unwrap();
        let vault = Mutex::new(Some(v));
        let args = Value::Object(
            [("action".into(), Value::String("click".into()))]
                .into_iter()
                .collect(),
        );
        let t = Ticket::begin(&vault, "thread", "browser.act", &args).unwrap();
        assert!(!t.needs_readback());
        assert!(t.after_readback(&vault, "browser.act", &args).is_err());
        assert!(Ticket::begin(&vault, "thread", "computer.act", &args).is_err());
    }
    #[test]
    fn journal_atomic_reservation_capacity_and_completion_gate() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let seed = uuid::Uuid::new_v4();
        Vault::create(&root, seed.as_bytes()).unwrap();
        let mut v = Vault::open(&root).unwrap();
        v.unlock(seed.as_bytes()).unwrap();
        let vault = Mutex::new(Some(v));
        let args = Value::Object(
            [("path".into(), Value::String("report.md".into()))]
                .into_iter()
                .collect(),
        );
        let start = || Ticket::begin(&vault, "same", "fs.write", &args).is_ok();
        std::thread::scope(|s| {
            let a = s.spawn(start);
            let b = s.spawn(start);
            assert_ne!(a.join().unwrap(), b.join().unwrap());
        });
        with_ledger(&vault, |l| {
            capture_into(&mut l.tasks, "write a detailed report on languages", "same")
        });
        assert!(current_goal_leg(&vault, "same").is_some());
        assert_eq!(mark_completed(&vault, "same", Some("report.md")), 0);
        for i in 1..MAX_TASKS {
            Ticket::begin(&vault, &format!("thread-{i}"), "fs.write", &args).unwrap();
        }
        assert!(Ticket::begin(&vault, "overflow", "fs.write", &args).is_err());
        assert!(status_report(&vault, "same").contains(HOLD));
        mark_abandoned(&vault, "same");
        assert!(Ticket::begin(&vault, "overflow", "fs.write", &args).is_ok());
    }

    #[test]
    fn journal_mutual_exclusion_and_task_drift() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let seed = uuid::Uuid::new_v4();
        Vault::create(&root, seed.as_bytes()).unwrap();
        let mut v = Vault::open(&root).unwrap();
        v.unlock(seed.as_bytes()).unwrap();
        let vault = Arc::new(Mutex::new(Some(v)));
        let args = Value::parse_json(r#"{"path":"report.md","content":"one"}"#).unwrap();
        let bind = || Lease::bind(vault.clone(), "thread", "fill form", "plan", 1);
        let begin = || Ticket::begin(&vault, "thread", "fs.write", &args);
        let form = bind().unwrap();
        assert!(form.update(0, true, None));
        assert!(begin().is_err());
        assert!(form.update(1, false, None));
        let ticket = begin().unwrap();
        assert!(bind().is_err());
        assert!(!form.update(0, false, Some("verified")));
        with_ledger(&vault, |l| {
            capture_into(
                &mut l.tasks,
                "write a detailed report on languages",
                "thread",
            )
        });
        assert!(ticket.after_readback(&vault, "fs.write", &args).is_err());
        assert!(begin().is_err());
        assert_eq!(mark_completed(&vault, "thread", None), 0);
    }

    #[test]
    fn journal_read_only_evidence_survives_reopen_without_releasing_hold() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let seed = uuid::Uuid::new_v4();
        Vault::create(&root, seed.as_bytes()).unwrap();
        let open = || {
            let mut v = Vault::open(&root).unwrap();
            v.unlock(seed.as_bytes()).unwrap();
            v
        };
        let vault = Mutex::new(Some(open()));
        let dest = tmp.path().canonicalize().unwrap().join("paper.md");
        let args = Value::Object(
            [
                (
                    "filename".into(),
                    Value::String(dest.to_str().unwrap().into()),
                ),
                ("content".into(), Value::String("private body".into())),
            ]
            .into_iter()
            .collect(),
        );
        let start = || Ticket::begin(&vault, "thread", "doc.create", &args);
        drop(start().unwrap());
        std::fs::write(&dest, "private body").unwrap();
        *vault.lock().unwrap() = Some(open());
        let observe = |a: &Value| {
            observe_held(&vault, "thread", "doc.create", a, |path, expected| {
                std::fs::read_to_string(path).unwrap() == expected.unwrap()
            })
        };
        let mut edited = args.as_object().unwrap().clone();
        edited.insert("append".into(), Value::Bool(true));
        assert!(observe(&Value::Object(edited)).is_err());
        assert!(observe_held(&vault, "thread", "fs.copy", &args, |_, _| unreachable!()).is_err());
        assert!(observe_held(&vault, "thread", "doc.create", &args, |_, _| false).is_err());
        assert!(!status_report(&vault, "thread").contains("Destination matched"));
        observe(&args).unwrap();
        *vault.lock().unwrap() = Some(open());
        let report = status_report(&vault, "thread");
        assert!(report.contains("Destination matched") && report.contains(HOLD));
        assert!(start().is_err());
        assert!(observe_held(&vault, "thread", "doc.create", &args, |_, _| {
            mark_abandoned(&vault, "thread");
            drop(start().unwrap());
            true
        })
        .is_err());
        assert!(!status_report(&vault, "thread").contains("Destination matched"));
        assert!(start().is_err());
        assert_eq!(std::fs::read_to_string(dest).unwrap(), "private body");
    }
}

/// This digest is returned as the typed tool value, not as user text. The
/// verifier recomputes it over the same arguments and the entire disk read.
pub(crate) fn patch_receipt(args: &inbharat_harness_core::Value, after: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"workspace.patch/v1\0");
    h.update(args.to_canonical_json().as_bytes());
    h.update([0]);
    h.update(after.as_bytes());
    format!("patch09:{:x}", h.finalize())
}
#[test]
fn patch_receipt_requires_exact_replacement_and_scope() {
    use inbharat_harness_core::Value;
    let a = Value::parse_json(r#"{"path":"a","find":"blue","replace":"blue sky"}"#).unwrap();
    let expected = patch_receipt(&a, "blue sky");
    assert_eq!(expected, patch_receipt(&a, "blue sky"));
    assert_ne!(expected, patch_receipt(&a, "other"));
    assert_ne!(expected, patch_receipt(&a, "blue sky\n"));
    assert_ne!(expected, patch_receipt(&Value::Bool(true), "blue sky"));
    assert!(covered("workspace.patch", "", true, false));
}

#[cfg(test)]
mod nimbus09 {
    use super::*;
    fn args(tool: &str, path: &Path, content: &str) -> Json {
        let key = if tool == "fs.write" {
            "path"
        } else {
            "filename"
        };
        Json::Object(
            [
                (key.into(), Json::String(path.to_str().unwrap().into())),
                ("content".into(), Json::String(content.into())),
            ]
            .into_iter()
            .collect(),
        )
    }
    fn open(root: &Path) -> Mutex<Option<Vault>> {
        let mut v = Vault::open(root).unwrap();
        v.unlock(b"nimbus-fixture").unwrap();
        Mutex::new(Some(v))
    }
    #[test]
    fn nimbus09_exit_before_and_after_the_atomic_effect() {
        const CHILD: &str = "UNOONE_NIMBUS_DISPOSABLE_CHILD";
        if let Some(stage) = std::env::var_os(CHILD) {
            // Only the parent-created temporary fixture can enter this arm.
            let here = std::env::current_dir().unwrap().canonicalize().unwrap();
            let temp = std::env::temp_dir().canonicalize().unwrap();
            assert!(here.starts_with(temp));
            assert_eq!(
                std::fs::read(here.join("marker")).unwrap(),
                b"nimbus09-disposable"
            );
            let v = open(&here.join("vault"));
            let fs = RootedFs::new(here.join("grant")).unwrap();
            let lane = stage.to_str().unwrap();
            assert!(matches!(lane, "before" | "after"));
            let path = fs.root().join(format!("{lane}.txt"));
            let a = args("fs.write", &path, "once");
            let _live = Ticket::reserve(&v, lane, "fs.write", &a, true, std::slice::from_ref(&fs))
                .unwrap()
                .unwrap();
            if lane == "after" {
                fs.write_text_atomic(&path, "once").unwrap();
            }
            // No Rust destructors, no verification callback, no explicit unlock.
            std::process::exit(73);
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        Vault::create(&root, b"nimbus-fixture").unwrap();
        std::fs::write(tmp.path().join("marker"), b"nimbus09-disposable").unwrap();
        let dir = tmp.path().join("grant");
        std::fs::create_dir(&dir).unwrap();
        let fs = RootedFs::new(dir).unwrap();
        for lane in ["before", "after"] {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(tmp.path())
                .env(CHILD, lane)
                .args([
                    "nimbus09_exit_before_and_after_the_atomic_effect",
                    "--test-threads=1",
                ])
                .status()
                .unwrap();
            assert_eq!(result.code(), Some(73));
            let v = open(&root);
            let path = fs.root().join(format!("{lane}.txt"));
            let a = args("fs.write", &path, "once");
            let proposed =
                || Ticket::reserve(&v, lane, "fs.write", &a, true, std::slice::from_ref(&fs)).err();
            assert!(status_report(&v, lane).contains(HOLD));
            if lane == "before" {
                assert_eq!(proposed(), Some(HOLD));
                assert!(!path.exists());
            } else {
                assert_eq!(proposed(), Some(RECOVERED));
                assert_eq!(proposed(), Some(DUPLICATE));
                assert!(status_report(&v, "before").contains(HOLD));
                assert_eq!(fs.read_text(path).unwrap(), "once");
            }
            let l = load_ledger(v.lock().unwrap().as_mut().unwrap()).unwrap();
            assert!(
                l.action_receipts09.is_empty(),
                "disk match is never a live-dispatch receipt"
            );
        }
    }
    #[test]
    fn mainsail09_bridge_terminal_bookkeeping_preserves_exact_witness() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        Vault::create(&root, b"nimbus-fixture").unwrap();
        let fs = RootedFs::new(tmp.path()).unwrap();
        let roots = std::slice::from_ref(&fs);
        let goal = "write a detailed report on languages with 7 sections";
        assert!(task_shaped(goal) && document_job_for_goal(goal).is_some());
        for lane in ["first", "existing", "clean"] {
            let v = open(&root);
            let dest = fs.root().join(format!("{lane}.md"));
            let a = args("doc.create", &dest, "once");
            if lane == "existing" {
                capture(&v, goal, lane);
                assert_eq!(
                    record_document_progress(&v, lane, "prior.md", 1, 100, "prior"),
                    1
                );
            }
            let live = Ticket::reserve(&v, lane, "doc.create", &a, true, roots)
                .unwrap()
                .unwrap();
            fs.write_text_atomic(&dest, "once").unwrap();
            if lane == "clean" {
                drop(live);
                assert_eq!(capture(&v, goal, lane), 0);
                assert_eq!(mark_completed(&v, lane, Some("clean.md")), 0);
            } else {
                record_stopped_run(&v, lane, goal, true);
                assert_eq!(
                    Ticket::reserve(&v, lane, "doc.create", &a, true, roots).err(),
                    Some(HOLD)
                );
                assert_eq!(live.after_readback(&v, "doc.create", &a), Err(HOLD));
            }
            assert_eq!(
                record_document_progress(&v, lane, "other.md", 2, 200, "new"),
                0
            );
            assert_eq!(record_surface_run(&v, lane, "open browser", "held"), 0);
            drop(v);
            let v = open(&root);
            let retry = || Ticket::reserve(&v, lane, "doc.create", &a, false, roots).err();
            assert_eq!(retry(), Some(RECOVERED));
            assert_eq!(retry(), Some(DUPLICATE));
            let ledger = load_ledger(v.lock().unwrap().as_mut().unwrap()).unwrap();
            let task = ledger.tasks.iter().find(|t| t.conversation_id == lane);
            if lane == "existing" {
                let t = task.unwrap();
                assert_eq!(t.status, ActiveTaskStatus::Interrupted);
                assert_eq!(t.artifact.as_deref(), Some("prior.md"));
                assert_eq!(t.document_job.as_ref().unwrap().completed_sections, 1);
            } else {
                assert!(task.is_none());
            }
        }
        let v = open(&root);
        record_stopped_run(&v, "ordinary", goal, true);
        assert_eq!(current_goal_leg(&v, "ordinary").as_deref(), Some(goal));
    }

    #[test]
    fn nimbus09_quiescence_transition_current_grant_and_no_replay() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        Vault::create(&root, b"nimbus-fixture").unwrap();
        let dir = tmp.path().join("grant");
        std::fs::create_dir(&dir).unwrap();
        let fs = RootedFs::new(dir).unwrap();
        let roots = std::slice::from_ref(&fs);
        let dest = fs.root().join("report.md");
        let a = args("doc.create", &dest, "α private body\n");
        let v = open(&root);
        capture(&v, "write a detailed report about language", "lane");
        let live = Ticket::reserve(&v, "lane", "doc.create", &a, true, roots)
            .unwrap()
            .unwrap();
        fs.write_text_atomic(&dest, "α private body\n").unwrap();
        drop(v);
        let v = open(&root);
        let next =
            |scope: &[RootedFs]| Ticket::reserve(&v, "lane", "doc.create", &a, false, scope).err();
        assert_eq!(next(roots), Some(HOLD));
        assert_eq!(mark_abandoned(&v, "lane"), 0);
        assert!(status_report(&v, "lane").contains(HOLD));
        drop(live);
        assert_eq!(mark_interrupted(&v, "lane"), 1);
        assert_eq!(next(&[]), Some(HOLD));
        fs.write_text_atomic(&dest, "α private body ").unwrap();
        assert_eq!(next(roots), Some(HOLD));
        fs.write_text_atomic(&dest, "α private body\n").unwrap();
        assert_eq!(next(roots), Some(RECOVERED));
        let report = status_report(&v, "lane");
        assert!(
            report.contains(RECOVERED) && report.contains("completed: 0") && !report.contains(HOLD)
        );
        assert!(continuation_leg(&v, "lane").contains(RECOVERED));
        assert!(!status_report(&v, "other").contains(RECOVERED));
        drop(v);
        let v = open(&root);
        let b = args("fs.write", &dest, "α private body\n");
        for on in [true, false] {
            assert_eq!(
                Ticket::reserve(&v, "lane", "doc.create", &a, on, roots).err(),
                Some(DUPLICATE)
            );
            assert_eq!(
                Ticket::reserve(&v, "lane", "fs.write", &b, on, roots).err(),
                Some(DUPLICATE)
            );
        }
        let new = args("fs.write", &dest, "different");
        let t = Ticket::reserve(&v, "lane", "fs.write", &new, true, roots)
            .unwrap()
            .unwrap();
        assert_eq!(fs.read_text(&dest).unwrap(), "α private body\n");
        drop(t);
        assert_eq!(
            Ticket::reserve(&v, "lane", "fs.write", &new, true, roots).err(),
            Some(HOLD)
        );
        fs.write_text_atomic(&dest, "different").unwrap();
        assert_eq!(
            Ticket::reserve(&v, "lane", "fs.write", &new, true, roots).err(),
            Some(RECOVERED)
        );
        let l = load_ledger(v.lock().unwrap().as_mut().unwrap()).unwrap();
        assert_eq!(l.reconciled09.len(), 2);
        assert!(!serde_json::to_string(&l).unwrap().contains("private body"));
    }
    #[test]
    fn nimbus09_preexisting_match_append_task_drift_and_symlink_stay_held() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        Vault::create(&root, b"nimbus-fixture").unwrap();
        let v = open(&root);
        let fs = RootedFs::new(tmp.path()).unwrap();
        let roots = std::slice::from_ref(&fs);
        let dest = fs.root().join("a.txt");
        let a = args("doc.create", &dest, "body");
        let reserve =
            |lane: &str, a: &Json| Ticket::reserve(&v, lane, "doc.create", a, true, roots);
        fs.write_text_atomic(&dest, "body").unwrap();
        drop(reserve("preexisting", &a).unwrap());
        assert_eq!(reserve("preexisting", &a).err(), Some(HOLD));
        let mut append = a.as_object().unwrap().clone();
        append.insert("append".into(), Json::Bool(true));
        let append = Json::Object(append);
        std::fs::remove_file(&dest).unwrap();
        drop(reserve("append", &append).unwrap());
        drop(reserve("changed", &a).unwrap());
        // Simulate an actual competing ledger edit, not terminal capture
        // (which now correctly defers while the reservation is pending).
        with_ledger(&v, |l| {
            capture_into(
                &mut l.tasks,
                "write a detailed report on languages",
                "changed",
            )
        });
        mark_interrupted(&v, "changed");
        fs.write_text_atomic(&dest, "body").unwrap();
        assert_eq!(reserve("append", &append).err(), Some(HOLD));
        assert_eq!(reserve("changed", &a).err(), Some(HOLD));
        #[cfg(unix)]
        {
            let alias = fs.root().join("alias.txt");
            let link = args("doc.create", &alias, "body");
            drop(reserve("link", &link).unwrap());
            std::os::unix::fs::symlink(dest, alias).unwrap();
            assert_eq!(reserve("link", &link).err(), Some(HOLD));
        }
    }
}
