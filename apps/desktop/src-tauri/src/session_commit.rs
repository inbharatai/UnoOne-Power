//! A short, non-waiting fence between Vault installation and the desktop
//! worker's post-run commits. This never gates emergency lock/slot removal.
//! Acquire BEFORE the Vault mutex. Never wait while holding that mutex.
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
static SLOT: RwLock<()> = RwLock::new(());

pub(crate) fn installation() -> Result<RwLockWriteGuard<'static, ()>, String> {
    SLOT.try_write()
        .map_err(|_| "Finishing a prior task. Retry unlock after it settles.".into())
}

pub(crate) fn post_run(current: impl FnOnce() -> bool) -> Option<RwLockReadGuard<'static, ()>> {
    let guard = SLOT.try_read().ok()?;
    current().then_some(guard)
}

#[test]
fn authorizes_after_acquiring_and_blocks_replacement_but_not_removal() {
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    let epoch = AtomicU64::new(7);
    let guard = post_run(|| {
        assert!(installation().is_err());
        epoch.load(SeqCst) == 7
    })
    .unwrap();
    assert!(std::thread::spawn(|| installation().is_err())
        .join()
        .unwrap());
    epoch.fetch_add(1, SeqCst); // Emergency lock invalidates and can clear the slot.
    assert!(post_run(|| epoch.load(SeqCst) == 7).is_none());
    assert!(installation().is_err());
    drop(guard);
    let writer = installation().unwrap();
    assert!(post_run(|| true).is_none());
    drop(writer);
    assert!(post_run(|| epoch.load(SeqCst) == 7).is_none());
    assert!(post_run(|| epoch.load(SeqCst) == 8).is_some());
}
