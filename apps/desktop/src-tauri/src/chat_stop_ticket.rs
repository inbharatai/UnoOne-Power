//! Process-local, one-use cancellation tickets. A ticket carries no tool grant,
//! payload, provider permission, or durable task identity.
use inbharat_harness_core::{CancelCause, CancellationToken};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

const TTL: Duration = Duration::from_secs(30);
const CAP: usize = 64;
const VAULT_CHANGED: &str =
    "Vault locked or changed. No Harness request was started. No local fallback.";
const UNAVAILABLE: &str =
    "Chat start ticket unavailable. No Harness request was started. No local fallback.";

// Serial-number ordering remains correct across u64 wrap as long as no live
// entry spans 2^63 lock events (pending tickets expire in 30 seconds).
pub(super) fn before_epoch(epoch: u64, cutoff: u64) -> bool {
    let distance = cutoff.wrapping_sub(epoch);
    distance != 0 && distance < (1u64 << 63)
}

// Hold the authoritative slot across the ticket operation. Lock teardown
// closes this slot before sweeping tickets; the captured epoch also prevents a
// waiter from crossing a lock/re-unlock into a different session.
pub(super) fn with_vault<T, R>(
    vault: &Mutex<Option<T>>,
    epoch: &AtomicU64,
    expected: u64,
    is_unlocked: impl FnOnce(&T) -> bool,
    operation: impl FnOnce() -> Result<R, String>,
) -> Result<R, String> {
    let slot = vault.lock().map_err(|_| VAULT_CHANGED)?;
    if epoch.load(Ordering::SeqCst) != expected || !slot.as_ref().is_some_and(is_unlocked) {
        return Err(VAULT_CHANGED.into());
    }
    operation()
}

#[derive(Default)]
pub(super) struct Tickets(Mutex<TicketState>);
#[derive(Default)]
struct TicketState {
    entries: HashMap<String, Entry>,
    // Bounded receipts are separate from the live-ticket capacity. If evicted,
    // the terminal unavailable error lets the UI report uncertainty honestly.
    stopped: VecDeque<(String, Entry)>,
}
struct Entry {
    window: String,
    conversation: String,
    epoch: u64,
    issued: Instant,
    cancel: CancellationToken,
    claimed: bool,
    identity: Arc<()>,
}
impl Entry {
    fn matches(&self, window: &str, conversation: &str, epoch: u64) -> bool {
        self.window == window && self.conversation == conversation && self.epoch == epoch
    }
}
fn prune(state: &mut TicketState) {
    state
        .entries
        .retain(|_, entry| entry.claimed || entry.issued.elapsed() < TTL);
    state
        .stopped
        .retain(|(_, entry)| entry.issued.elapsed() < TTL);
}
fn conversation_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn ticket_ok(id: &str) -> bool {
    id.len() == 36 && uuid::Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 4)
}
impl Tickets {
    pub(super) fn issue(
        &self,
        window: &str,
        conversation: &str,
        epoch: u64,
    ) -> Result<String, String> {
        if window != "main" || !conversation_ok(conversation) {
            return Err(UNAVAILABLE.into());
        }
        let mut state = self.0.lock().map_err(|_| UNAVAILABLE)?;
        prune(&mut state);
        if state.entries.len() >= CAP {
            return Err(UNAVAILABLE.into());
        }
        let id = uuid::Uuid::new_v4().to_string();
        if state.stopped.iter().any(|(old, _)| old == &id) {
            return Err(UNAVAILABLE.into());
        }
        match state.entries.entry(id.clone()) {
            std::collections::hash_map::Entry::Occupied(_) => return Err(UNAVAILABLE.into()),
            std::collections::hash_map::Entry::Vacant(slot) => slot.insert(Entry {
                window: window.into(),
                conversation: conversation.into(),
                epoch,
                issued: Instant::now(),
                cancel: CancellationToken::new(),
                claimed: false,
                identity: Arc::new(()),
            }),
        };
        Ok(id)
    }
    pub(super) fn claim<'a>(
        &'a self,
        id: &'a str,
        window: &str,
        conversation: &str,
        epoch: u64,
    ) -> Result<Claim<'a>, String> {
        if !ticket_ok(id) {
            return Err(UNAVAILABLE.into());
        }
        let mut state = self.0.lock().map_err(|_| UNAVAILABLE)?;
        prune(&mut state);
        if let Some(index) = state
            .stopped
            .iter()
            .position(|(key, entry)| key == id && entry.matches(window, conversation, epoch))
        {
            let (_, entry) = state.stopped.remove(index).expect("receipt index");
            return Err(entry
                .cancel
                .check("harness.ticket")
                .unwrap_err()
                .to_string());
        }
        let entry = state
            .entries
            .get_mut(id)
            .filter(|entry| !entry.claimed && entry.matches(window, conversation, epoch))
            .ok_or(UNAVAILABLE)?;
        if let Err(error) = entry.cancel.check("harness.ticket") {
            state.entries.remove(id); // A stopped ticket is consumed, never replayed.
            return Err(error.to_string());
        }
        entry.claimed = true;
        Ok(Claim {
            tickets: self,
            id,
            token: entry.cancel.clone(),
            identity: entry.identity.clone(),
        })
    }
    pub(super) fn stop(&self, id: &str, window: &str, conversation: &str, epoch: u64) -> bool {
        if !ticket_ok(id) {
            return false;
        }
        let Ok(mut state) = self.0.lock() else {
            return false;
        };
        prune(&mut state);
        let Some(entry) = state
            .entries
            .get(id)
            .filter(|entry| entry.matches(window, conversation, epoch))
        else {
            return false;
        };
        let cancelled = entry.cancel.cancel(CancelCause::User);
        if !entry.claimed {
            let entry = state.entries.remove(id).expect("matched pending entry");
            if cancelled {
                if state.stopped.len() == CAP {
                    state.stopped.pop_front();
                }
                state.stopped.push_back((id.to_owned(), entry));
            }
        }
        cancelled
    }
    // The cutoff is advanced under the vault slot mutex at authoritative close.
    // New sessions use cutoff or later; old sweeps must never touch them.
    pub(super) fn stop_before(&self, cutoff: u64) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        state.entries.retain(|_, entry| {
            if before_epoch(entry.epoch, cutoff) {
                entry.cancel.cancel(CancelCause::Parent);
                false
            } else {
                true
            }
        });
        state
            .stopped
            .retain(|(_, entry)| !before_epoch(entry.epoch, cutoff));
    }
    #[cfg(test)]
    pub(super) fn stop_all(&self) {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        for entry in state.entries.drain().map(|(_, entry)| entry) {
            entry.cancel.cancel(CancelCause::Parent);
        }
        state.stopped.clear();
    }
}
pub(super) struct Claim<'a> {
    tickets: &'a Tickets,
    id: &'a str,
    token: CancellationToken,
    identity: Arc<()>,
}
impl Claim<'_> {
    pub(super) fn token(&self) -> CancellationToken {
        self.token.clone()
    }
}
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut entries = self.tickets.0.lock().unwrap_or_else(|e| e.into_inner());
        if entries
            .entries
            .get(self.id)
            .is_some_and(|entry| Arc::ptr_eq(&entry.identity, &self.identity))
        {
            entries.entries.remove(self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{atomic::AtomicU64, mpsc, Barrier};
    use std::thread;

    #[test]
    fn stopped_receipt_is_exact_single_use_and_does_not_consume_live_capacity() {
        let tickets = Tickets::default();
        let ids: Vec<_> = (0..CAP)
            .map(|_| tickets.issue("main", "a", 5).unwrap())
            .collect();
        for id in &ids {
            assert!(tickets.stop(id, "main", "a", 5));
        }
        let fresh: Vec<_> = (0..CAP)
            .map(|_| tickets.issue("main", "a", 5).unwrap())
            .collect();
        assert!(tickets.issue("main", "a", 5).is_err());
        assert_eq!(
            tickets.claim(&ids[0], "main", "wrong", 5).err().unwrap(),
            UNAVAILABLE
        );
        assert_eq!(
            tickets.claim(&ids[0], "other", "a", 5).err().unwrap(),
            UNAVAILABLE
        );
        assert_eq!(
            tickets.claim(&ids[0], "main", "a", 6).err().unwrap(),
            UNAVAILABLE
        );
        assert_eq!(
            tickets.claim(&ids[0], "main", "a", 5).err().unwrap(),
            "cancelled:harness.ticket: user"
        );
        assert_eq!(
            tickets.claim(&ids[0], "main", "a", 5).err().unwrap(),
            UNAVAILABLE
        );
        let live = tickets.claim(&fresh[0], "main", "a", 5).unwrap();
        assert!(!live.token().is_cancelled());
    }

    #[test]
    fn bounded_receipt_eviction_and_expiry_return_exact_unavailable() {
        let tickets = Tickets::default();
        let mut ids = Vec::new();
        for _ in 0..CAP + 1 {
            let id = tickets.issue("main", "a", 5).unwrap();
            assert!(tickets.stop(&id, "main", "a", 5));
            ids.push(id);
        }
        assert_eq!(tickets.0.lock().unwrap().stopped.len(), CAP);
        assert_eq!(
            tickets.claim(&ids[0], "main", "a", 5).err().unwrap(),
            UNAVAILABLE
        );
        assert_eq!(
            tickets.claim(&ids[1], "main", "a", 5).err().unwrap(),
            "cancelled:harness.ticket: user"
        );
        tickets
            .0
            .lock()
            .unwrap()
            .stopped
            .front_mut()
            .unwrap()
            .1
            .issued = Instant::now() - TTL;
        assert_eq!(
            tickets.claim(&ids[2], "main", "a", 5).err().unwrap(),
            UNAVAILABLE
        );
        assert!(tickets.issue("main", "a", 5).is_ok());
    }

    #[test]
    fn delayed_sweep_preserves_reunlocked_pending_and_claimed_tickets() {
        let tickets = Tickets::default();
        let old = tickets.issue("main", "old", 7).unwrap();
        let old_claim = tickets.claim(&old, "main", "old", 7).unwrap();
        let old_pending = tickets.issue("main", "old", 7).unwrap();
        let new_pending = tickets.issue("main", "new", 8).unwrap();
        let new_active = tickets.issue("main", "new", 8).unwrap();
        let new_claim = tickets.claim(&new_active, "main", "new", 8).unwrap();
        tickets.stop_before(8);
        assert_eq!(old_claim.token().cause(), Some(CancelCause::Parent));
        assert!(tickets.claim(&old_pending, "main", "old", 7).is_err());
        assert!(!new_claim.token().is_cancelled());
        assert!(tickets.claim(&new_pending, "main", "new", 8).is_ok());
        assert!(tickets.stop(&new_active, "main", "new", 8));
    }

    #[test]
    fn blocked_old_sweep_cannot_cancel_reunlocked_ticket() {
        let vault = Mutex::new(Some(true));
        let epoch = AtomicU64::new(5);
        let tickets = Tickets::default();
        let old = with_vault(
            &vault,
            &epoch,
            5,
            |v| *v,
            || tickets.issue("main", "old", 5),
        )
        .unwrap();
        let old_claim = tickets.claim(&old, "main", "old", 5).unwrap();
        let closed = Barrier::new(2);
        let allow_sweep = Barrier::new(2);
        thread::scope(|scope| {
            let close = scope.spawn(|| {
                epoch.fetch_add(1, Ordering::SeqCst);
                let mut slot = vault.lock().unwrap();
                let cutoff = epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
                *slot = None;
                drop(slot);
                closed.wait();
                allow_sweep.wait();
                tickets.stop_before(cutoff);
            });
            closed.wait();
            *vault.lock().unwrap() = Some(true);
            let current = epoch.load(Ordering::SeqCst);
            let id = with_vault(
                &vault,
                &epoch,
                current,
                |v| *v,
                || tickets.issue("main", "new", current),
            )
            .unwrap();
            let owner = tickets.claim(&id, "main", "new", current).unwrap();
            allow_sweep.wait();
            close.join().unwrap();
            assert_eq!(old_claim.token().cause(), Some(CancelCause::Parent));
            assert!(!owner.token().is_cancelled());
            assert!(tickets.stop(&id, "main", "new", current));
        });
    }

    #[test]
    fn epoch_order_wrap_and_overlapping_sweeps() {
        assert!(before_epoch(u64::MAX, 0));
        assert!(!before_epoch(0, u64::MAX));
        let tickets = Tickets::default();
        let newest = tickets.issue("main", "a", 0).unwrap();
        tickets.stop_before(u64::MAX);
        assert!(tickets.claim(&newest, "main", "a", 0).is_ok());
    }

    #[test]
    fn pending_stops_free_capacity_and_preserve_exact_scope() {
        let t = Tickets::default();
        let ids: Vec<_> = (0..CAP)
            .map(|_| t.issue("main", "same", 1).unwrap())
            .collect();
        assert!(t.issue("main", "same", 1).is_err());
        assert!(!t.stop(&ids[0], "other", "same", 1));
        assert!(!t.stop(&ids[0], "main", "wrong", 1));
        assert!(t.issue("main", "same", 1).is_err());
        for id in &ids {
            assert!(t.stop(id, "main", "same", 1));
            assert!(!t.stop(id, "main", "same", 1));
            assert!(t.claim(id, "main", "same", 1).is_err());
        }
        for _ in 0..(CAP * 3) {
            let id = t.issue("main", "same", 1).unwrap();
            assert!(t.stop(&id, "main", "same", 1));
        }
        assert!(t.issue("main", "same", 1).is_ok());
    }

    #[test]
    fn authoritative_close_serializes_issue_and_sweep() {
        let vault = Mutex::new(Some(true));
        let epoch = AtomicU64::new(0);
        let tickets = Tickets::default();
        let entered = Barrier::new(2);
        let release = Barrier::new(2);
        thread::scope(|scope| {
            let issue = scope.spawn(|| {
                with_vault(
                    &vault,
                    &epoch,
                    0,
                    |v| *v,
                    || {
                        entered.wait();
                        release.wait();
                        tickets.issue("main", "conv", 0)
                    },
                )
                .unwrap()
            });
            entered.wait();
            epoch.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel();
            let vault_ref = &vault;
            let epoch_ref = &epoch;
            let tickets_ref = &tickets;
            let close = scope.spawn(move || {
                let vault = vault_ref;
                let epoch = epoch_ref;
                let tickets = tickets_ref;
                tx.send(()).unwrap();
                let mut slot = vault.lock().unwrap();
                epoch.fetch_add(1, Ordering::SeqCst);
                *slot = None;
                drop(slot);
                tickets.stop_all();
            });
            rx.recv().unwrap();
            release.wait();
            let id = issue.join().unwrap();
            close.join().unwrap();
            assert!(tickets.claim(&id, "main", "conv", 0).is_err());
        });
    }

    #[test]
    fn waiter_captured_after_pre_bump_cannot_cross_close_and_reunlock() {
        let vault = Mutex::new(Some(true));
        let epoch = AtomicU64::new(0);
        let tickets = Tickets::default();
        let guard = vault.lock().unwrap();
        epoch.fetch_add(1, Ordering::SeqCst);
        let captured = epoch.load(Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                tx.send(()).unwrap();
                with_vault(
                    &vault,
                    &epoch,
                    captured,
                    |v| *v,
                    || tickets.issue("main", "conv", captured),
                )
            });
            rx.recv().unwrap();
            // Model close and a fast re-unlock before the waiter gets the slot.
            epoch.fetch_add(1, Ordering::SeqCst);
            drop(guard);
            assert!(waiter.join().unwrap().is_err());
            assert_eq!(tickets.0.lock().unwrap().entries.len(), 0);
            assert!(with_vault(
                &vault,
                &epoch,
                2,
                |v| *v,
                || tickets.issue("main", "conv", 2)
            )
            .is_ok());
        });
    }

    #[test]
    fn concurrent_stop_and_claim_have_one_linearized_outcome() {
        for _ in 0..128 {
            let tickets = Tickets::default();
            let id = tickets.issue("main", "race", 1).unwrap();
            let start = Barrier::new(3);
            thread::scope(|scope| {
                let stop = scope.spawn(|| {
                    start.wait();
                    tickets.stop(&id, "main", "race", 1)
                });
                let claim = scope.spawn(|| {
                    start.wait();
                    tickets.claim(&id, "main", "race", 1).map(|claim| {
                        // Keep the claim alive until stop has completed.
                        while !claim.token().is_cancelled() {
                            thread::yield_now();
                        }
                    })
                });
                start.wait();
                assert!(stop.join().unwrap());
                let _ = claim.join().unwrap();
            });
            assert!(tickets.claim(&id, "main", "race", 1).is_err());
        }
    }

    #[test]
    fn dropping_old_claim_does_not_remove_a_replaced_entry() {
        let t = Tickets::default();
        let id = t.issue("main", "same", 1).unwrap();
        let old = t.claim(&id, "main", "same", 1).unwrap();
        t.stop_all();
        let replacement = t.issue("main", "same", 2).unwrap();
        {
            let mut entries = t.0.lock().unwrap();
            let e = entries.entries.remove(&replacement).unwrap();
            entries.entries.insert(id.clone(), e);
        }
        drop(old);
        assert!(t.claim(&id, "main", "same", 2).is_ok());
    }

    #[test]
    fn rc407_stop_ticket_stopped_before_native_claim_cannot_dispatch_or_replay() {
        let t = Tickets::default();
        let a = t.issue("main", "conv-a", 1).unwrap();
        assert!(t.stop(&a, "main", "conv-a", 1));
        assert!(t.claim(&a, "main", "conv-a", 1).is_err());
        assert!(t.claim(&a, "main", "conv-a", 1).is_err());
        assert!(!t.stop(&a, "main", "conv-a", 1));
    }
    #[test]
    fn rc407_stop_ticket_scope_and_new_same_thread_ticket_are_isolated() {
        let t = Tickets::default();
        let a = t.issue("main", "conv-a", 1).unwrap();
        let b = t.issue("main", "conv-a", 1).unwrap();
        assert!(!t.stop(&a, "other", "conv-a", 1));
        assert!(!t.stop(&a, "main", "conv-b", 1));
        assert!(!t.stop(&a, "main", "conv-a", 2));
        assert!(t.claim(&a, "main", "conv-b", 1).is_err());
        let old = t.claim(&a, "main", "conv-a", 1).unwrap();
        let new = t.claim(&b, "main", "conv-a", 1).unwrap();
        assert!(t.claim(&b, "main", "conv-a", 1).is_err());
        assert!(t.stop(&a, "main", "conv-a", 1));
        assert_eq!(old.token().cause(), Some(CancelCause::User));
        assert!(!new.token().is_cancelled());
        drop(old);
        assert!(!t.stop(&a, "main", "conv-a", 1));
        assert!(!new.token().is_cancelled());
        assert!(t.stop(&b, "main", "conv-a", 1));
    }
    #[test]
    fn rc407_stop_ticket_expiry_capacity_and_lock_fail_closed() {
        let t = Tickets::default();
        let active = t.issue("main", "conv-a", 1).unwrap();
        let owner = t.claim(&active, "main", "conv-a", 1).unwrap();
        let pending = t.issue("main", "conv-a", 1).unwrap();
        {
            let mut m = t.0.lock().unwrap();
            for k in [&active, &pending] {
                m.entries.get_mut(k).unwrap().issued = Instant::now() - TTL;
            }
        }
        assert!(t.claim(&pending, "main", "conv-a", 1).is_err());
        assert!(t.stop(&active, "main", "conv-a", 1)); // TTL never unbinds a live command.
        let another = t.issue("main", "conv-b", 1).unwrap();
        let running = t.claim(&another, "main", "conv-b", 1).unwrap();
        for _ in 2..CAP {
            t.issue("main", "conv-c", 1).unwrap();
        }
        assert!(t.issue("main", "conv-c", 1).is_err());
        t.stop_all();
        assert!(owner.token().is_cancelled() && running.token().is_cancelled());
        assert!(t.claim(&another, "main", "conv-b", 2).is_err());
        assert!(t.issue("main", "conv-c", 2).is_ok());
    }
}
