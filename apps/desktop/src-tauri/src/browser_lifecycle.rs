use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

// Even tickets identify a lifetime; odd tickets fence bindings while native
// destruction is pending. Never hold the session mutex across a webview call.
#[derive(Default)]
pub(crate) struct Lifecycle(AtomicU64);
impl Lifecycle {
    // Lock must fence even an in-progress switch/close without reopening its odd fence.
    pub fn invalidate(&self) {
        self.0.fetch_add(2, SeqCst);
    }
    pub fn ticket(&self) -> Result<u64, String> {
        let n = self.0.load(SeqCst);
        if n % 2 == 0 {
            Ok(n)
        } else {
            Err("Browser is closing".into())
        }
    }
    // Only a new, unpinned open may wait for an already closing lifetime.
    // Never rebind a read/action, skip an invalidation, or replay a request.
    pub fn next_open(&self) -> u64 {
        let n = self.0.load(SeqCst);
        n.wrapping_add(n & 1)
    }
    pub fn wait_open(&self, target: u64, mut pause: impl FnMut()) -> Result<u64,String> {
        for n in 0..=30 {
            let current = self.0.load(SeqCst);
            if current == target && current & 1 == 0 { return Ok(current); }
            if current & 1 == 0 || current.wrapping_add(1) != target {
                return Err("Browser session changed".into());
            }
            if n < 30 { pause(); }
        }
        Err("Browser is still closing. Reopen the panel after it closes.".into())
    }
    pub fn check(&self, ticket: u64) -> Result<(), String> {
        if self.ticket()? == ticket {
            Ok(())
        } else {
            Err("Browser session changed".into())
        }
    }
    pub fn closing(&self, ticket: u64) -> Result<Closing<'_>, String> {
        self.0
            .compare_exchange(ticket, ticket + 1, SeqCst, SeqCst)
            .map_err(|_| "Browser session changed")?;
        Ok(Closing(self))
    }
}
pub(crate) struct Closing<'a>(&'a Lifecycle);
impl Drop for Closing<'_> {
    fn drop(&mut self) {
        self.0 .0.fetch_add(1, SeqCst);
    }
}

// Preparing a child binds a session before Windows has positioned and shown it.
// Only wait on the original open. Hide, lock, close and tab changes retire it.
// This loop only checks visibility, never navigates or dispatches an operation.
pub(crate) fn await_placement(
    mut current: impl FnMut() -> Result<(), String>,
    mut visible: impl FnMut() -> bool,
    mut pause: impl FnMut(),
) -> Result<(), String> {
    for _ in 0..80 {
        current()?;
        if visible() {
            return current();
        }
        pause();
    }
    Err("Browser panel did not become visible. Restore the panel before searching.".into())
}

// Inputs are canonical URLs from the native URL parser and webview.
// Same-domain policy alone does not prove the requested resource was reached.
pub(crate) fn same_address(expected: Option<&str>, observed: Option<&str>) -> bool {
    expected.is_some_and(|u| !u.is_empty() && Some(u) == observed)
}

// A bridge recheck alone cannot substitute for native location evidence.
pub(crate) fn dock_address_matches(
    payload: Option<&str>,
    recheck: Option<&str>,
    native: Option<&str>,
) -> bool {
    same_address(payload, recheck) && same_address(recheck, native)
}

pub(crate) fn observed_transition(
    before: (&str, f64),
    after: (&str, f64),
    native: Option<&str>,
    reload: bool,
) -> bool {
    same_address(native, Some(after.0)) && (before.1 != after.1 || (!reload && before.0 != after.0))
}

pub(crate) fn await_absence(
    mut exists: impl FnMut() -> bool,
    request: impl FnOnce() -> Result<(), String>,
    mut pause: impl FnMut(),
) -> Result<bool, String> {
    if !exists() {
        return Ok(false);
    }
    request()?;
    for _ in 0..80 {
        if !exists() {
            return Ok(true);
        }
        pause();
    }
    Err("Browser close requested but window disappearance was not confirmed".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rc09_fresh_open_waits_once_but_never_rebinds_a_pin_or_follows_lock() {
        let life = Lifecycle::default();
        let old = life.ticket().unwrap();
        assert_eq!(life.wait_open(life.next_open(), || panic!()), Ok(old));
        let mut guard = Some(life.closing(old).unwrap());
        let target = life.next_open();
        assert!(life.ticket().is_err());
        assert_eq!(life.wait_open(target, || drop(guard.take())), Ok(old+2));
        assert!(life.check(old).is_err());
        let mut guard = Some(life.closing(target).unwrap());
        let mut polls = 0;
        assert!(life.wait_open(life.next_open(), || polls += 1).is_err());
        assert_eq!(polls,30);
        assert!(life.wait_open(life.next_open(), || { life.invalidate(); drop(guard.take()); }).is_err());
        assert!(life.wait_open(target, || panic!()).is_err());
    }
    #[test]
    fn close_fences_late_probe_even_after_same_label_reopens() {
        let life = Lifecycle::default();
        let old = life.ticket().unwrap();
        let guard = life.closing(old).unwrap();
        assert!(life.ticket().is_err());
        assert!(life.closing(old).is_err());
        drop(guard);
        assert!(life.check(old).is_err());
        assert!(life.closing(old).is_err());
        assert!(life.check(life.ticket().unwrap()).is_ok());
    }
    #[test]
    fn switch_back_and_lock_during_close_never_revive_an_old_pin() {
        let life = Lifecycle::default();
        let primary = life.ticket().unwrap();
        drop(life.closing(primary).unwrap());
        let reference = life.ticket().unwrap();
        assert!(life.check(primary).is_err());
        drop(life.closing(reference).unwrap());
        let restored = life.ticket().unwrap();
        assert!(life.check(primary).is_err());
        assert!(life.check(reference).is_err());
        let guard = life.closing(restored).unwrap();
        life.invalidate();
        assert!(life.ticket().is_err());
        drop(guard);
        assert!(life.check(restored).is_err());
        assert!(life.check(restored + 2).is_err());
        assert_eq!(life.ticket().unwrap(), restored + 4);
    }
    #[test]
    fn a_prepared_dock_waits_for_placement_without_replaying_work() {
        let mut probes = 0;
        let mut waits = 0;
        assert!(await_placement(|| Ok(()), || { probes += 1; probes == 3 }, || waits += 1).is_ok());
        assert_eq!((probes, waits), (3, 2));
        assert!(await_placement(|| Ok(()), || false, || {}).is_err());
    }
    #[test]
    fn placement_is_cancelled_by_close_lock_or_hide_even_during_last_probe() {
        let life = Lifecycle::default();
        let old = life.ticket().unwrap();
        assert!(await_placement(|| life.check(old), || { life.invalidate(); true }, || panic!()).is_err());
        let old = life.ticket().unwrap();
        let _guard = life.closing(old).unwrap();
        assert!(await_placement(|| life.check(old), || panic!(), || panic!()).is_err());
        assert!(await_placement(|| Err("hidden".into()), || panic!(), || panic!()).is_err());
    }
    #[test]
    fn stale_close_never_creates_or_destroys() {
        assert_eq!(await_absence(|| false, || panic!(), || panic!()), Ok(false));
    }
    #[test]
    fn request_is_not_confirmation() {
        assert!(await_absence(|| true, || Ok(()), || {}).is_err());
        assert!(await_absence(|| true, || Err("refused".into()), || panic!()).is_err());
        let mut n = 0;
        assert_eq!(
            await_absence(
                || {
                    n += 1;
                    n < 4
                },
                || Ok(()),
                || {}
            ),
            Ok(true)
        );
    }
    #[test]
    fn different_path_query_fragment_or_missing_recheck_cannot_verify() {
        let url = Some("https://example.org/docs?q=a#top");
        assert!(same_address(url, url));
        for other in [
            None,
            Some("https://example.org/other?q=a#top"),
            Some("https://example.org/docs?q=b#top"),
            Some("https://example.org/docs?q=a"),
        ] {
            assert!(!same_address(url, other));
        }
        assert!(!same_address(None, None));
    }
    #[test]
    fn pinned_result_needs_three_agreeing_observations() {
        let a = Some("https://site.test/a");
        assert!(dock_address_matches(a, a, a));
        for other in [Some("https://site.test/b"), None] {
            assert!(!dock_address_matches(a, a, other));
            assert!(!dock_address_matches(a, other, a));
            assert!(!dock_address_matches(other, a, a));
        }
    }
    #[test]
    fn old_ready_document_and_disagreeing_native_url_are_not_evidence() {
        let a = ("https://a.test/old", 1.);
        let b = ("https://a.test/new", 2.);
        assert!(!observed_transition(a, a, Some(a.0), false));
        assert!(!observed_transition(a, b, Some(a.0), false));
        assert!(!observed_transition(a, b, None, false));
        assert!(observed_transition(a, b, Some(b.0), false));
    }
    #[test]
    fn reload_needs_new_document_but_anchor_can_change_in_place() {
        let a = ("https://a.test/", 1.);
        let b = ("https://a.test/#x", 1.);
        assert!(observed_transition(a, b, Some(b.0), false));
        assert!(!observed_transition(a, b, Some(b.0), true));
        assert!(observed_transition(a, (a.0, 2.), Some(a.0), true));
    }
}

pub(crate) const TAB_COUNT: usize = 4;
// The destination is an index into a fixed native allowlist, never a label.
// Legacy unaddressed switch only has meaning in the original pair.
pub(crate) fn destination(
    handles: &[usize; TAB_COUNT],
    active: usize,
    action: &str,
    requested: Option<usize>,
) -> Result<usize, String> {
    let next = match (action, requested) {
        ("add", None) if active == 0 => 1,
        ("switch", None) if active < 2 => 1 - active,
        ("remove", None) => 0,
        (_, Some(n)) => n,
        _ => return Err("Missing destination".into()),
    };
    if next < TAB_COUNT
        && next != active
        && active < TAB_COUNT
        && handles[active] != 0
        && match action {
            "add" => next != 0 && handles[next] == 0,
            "switch" => handles[next] != 0,
            "remove" => next == 0 && handles[0] != 0,
            _ => false,
        }
    {
        Ok(next)
    } else {
        Err("Invalid tab change".into())
    }
}

#[test]
fn four_independent_slots_never_infer_a_target_outside_legacy_pair() {
    let full = [1, 2, 3, 4];
    for i in 0..4 {
        for j in 0..=4 {
            assert_eq!(
                destination(&full, i, "switch", Some(j)).is_ok(),
                i != j && j < 4
            );
            assert!(destination(&full, i, "add", Some(j)).is_err());
        }
        assert_eq!(destination(&full, i, "remove", None).is_ok(), i != 0);
        assert_eq!(destination(&full, i, "switch", None).is_ok(), i < 2);
    }
    let sparse = [1, 0, 3, 0];
    assert_eq!(destination(&sparse, 2, "add", Some(3)), Ok(3));
    assert!(destination(&sparse, 2, "switch", Some(1)).is_err());
    assert_eq!(destination(&sparse, 0, "add", None), Ok(1));
    assert!(destination(&sparse, 2, "add", Some(usize::MAX)).is_err());
}
