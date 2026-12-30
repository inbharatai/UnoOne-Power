//! Explicit main-window local peer review. No hidden service, dispatcher or master-key export.
use crate::DesktopVaultState;
use std::sync::{atomic::Ordering, Arc, Mutex};
use tauri::Manager;
use unoone_local_peer_sync::{self as sync, IdentityChoice, Offer, Selection, Status};
use unoone_personal_agent_runtime as runtime;
// Never hold this gate while waiting for the vault, socket or persistence.
// Refresh is observational; closing a panel cancels transfers, not an explicit
// revocation. No replacement transfer may start until revoke finishes.
#[derive(Default)]
struct Sessions {
    generation: u64,
    revoking: bool,
}
static SESSION: Mutex<Sessions> = Mutex::new(Sessions {
    generation: 0,
    revoking: false,
});

struct RevokeGuard<'a>(&'a Mutex<Sessions>);
impl Drop for RevokeGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.revoking = false;
        }
    }
}

// Check before session arbitration: denied commands cannot invalidate an
// active generation. Cancellation and local revocation remain safe exits.
fn require_peer_scope(lab: bool, action: &str) -> Result<(), String> {
    if !matches!(action, "status" | "revoke")
        && !(lab && matches!(action, "identity" | "approve" | "sync" | "listen"))
    {
        return Err("Experimental peer sync requires a qualification-lab build.".into());
    }
    Ok(())
}

fn begin<'a>(
    gate: &'a Mutex<Sessions>,
    action: &str,
) -> Result<(u64, Option<RevokeGuard<'a>>), String> {
    let mut state = gate.lock().map_err(|_| "Peer session unavailable")?;
    if state.revoking {
        return Err("Peer revocation in progress; refresh after completion".into());
    }
    match action {
        "status" | "identity" => return Ok((state.generation, None)),
        "approve" | "sync" | "listen" | "cancel" | "revoke" => (),
        _ => return Err("Unknown peer action".into()),
    }
    state.generation = state.generation.wrapping_add(1);
    let guard = if action == "revoke" {
        state.revoking = true;
        Some(RevokeGuard(gate))
    } else {
        None
    };
    Ok((state.generation, guard))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub action: String,
    pub offer: Option<Offer>,
    pub selection: Option<Selection>,
    pub choice: Option<IdentityChoice>,
    pub compared_fingerprint: bool,
    pub address: String,
}
#[tauri::command]
pub async fn peer_sync_cancel(window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    begin(&SESSION, "cancel")?;
    Ok(())
}
#[tauri::command]
pub async fn peer_sync_command(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
    command: Command,
) -> Result<Status, String> {
    if window.label() != "main" {
        return Err("Pairing requires local user in main window".into());
    }
    require_peer_scope(crate::beta_scope::LAB, &command.action)?;
    if command.address.len() > 80 {
        return Err("Address too long".into());
    }
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    let vault = state.vault.clone();
    let (generation, revoke_guard) = begin(&SESSION, &command.action)?;
    let guard_app = app.clone();
    let session: sync::tls::SessionGuard = Arc::new(move || {
        SESSION
            .lock()
            .is_ok_and(|state| state.generation == generation)
            && guard_app
                .state::<DesktopVaultState>()
                .lock_epoch
                .load(Ordering::SeqCst)
                == epoch
    });
    tauri::async_runtime::spawn_blocking(move || {
        let _revoke_guard = revoke_guard;
        let (snapshot, ledger) = {
            let mut lock = vault.lock().map_err(|_| "Vault unavailable")?;
            sync::require(session(), "Session changed; reopen peer panel")?;
            let v = lock.as_mut().ok_or("Unlock vault first")?;
            // Dispatch local controls before any lab initialization or transport.
            let local = match command.action.as_str() {
                "status" => Some(sync::LocalReview::Status),
                "revoke" => Some(sync::LocalReview::Revoke(
                    command
                        .offer
                        .as_ref()
                        .ok_or("Review peer before revoking")?,
                )),
                _ => None,
            };
            if let Some(action) = local {
                return sync::review_existing(v, action, || session());
            }
            if command.action == "identity" {
                let ledger = runtime::load(v)?;
                sync::require(session(), "Session ended before identity setup")?;
                return sync::load(v, &ledger)?.status(&ledger);
            }
            let ledger = runtime::load_existing(v)?.ok_or("Missing personal ledger")?;
            let mut s = sync::load_existing(v, Some(&ledger))?.ok_or("Missing peer identity")?;
            sync::require(session(), "Session changed; reopen peer panel")?;
            match command.action.as_str() {
                "approve" => {
                    s.approve(
                        command.offer.ok_or("Missing offer")?,
                        command.selection.ok_or("Choose records")?,
                        command.choice.ok_or("Choose identity policy")?,
                        command.compared_fingerprint,
                        &ledger,
                    )?;
                    sync::require(session(), "Session ended before peer update")?;
                    sync::save(v, &s)?;
                    return s.status(&ledger);
                }
                "listen" | "sync" => {
                    s.active()?;
                    (s, ledger)
                }
                _ => return Err("Unknown peer action".into()),
            }
        };
        // No vault mutex held during socket waits. Lock epoch/session guard checked on every socket read/write.
        if command.action == "listen" {
            sync::tls::listen_once(&command.address, &snapshot, session.clone(), |request| {
                let mut lock = vault.lock().map_err(|_| "Vault unavailable")?;
                sync::require(session(), "Session ended; no ACK")?;
                let v = lock.as_mut().ok_or("Unlock vault first")?;
                let mut local = runtime::load_existing(v)?.ok_or("Missing personal ledger")?;
                let current =
                    sync::load_existing(v, Some(&local))?.ok_or("Missing peer identity")?;
                current.check_session(&snapshot)?;
                let mut next = current.receive(&request.page)?;
                next.merge_into(&mut local)?;
                let page = next.page(&local, request.want_after)?;
                next.sent_ack = next.sent_ack.max(request.want_after);
                sync::require(session(), "Session ended; no ACK")?;
                if next.active()?.choice == IdentityChoice::UnifyArchive {
                    runtime::save(v, &local)?;
                    sync::require(
                        session(),
                        "Session ended after ledger write; retry page to reconcile",
                    )?;
                }
                sync::save(v, &next)?;
                Ok(sync::Reply {
                    page,
                    acknowledged: next.received.len() as u64,
                })
            })?;
        } else {
            let page = snapshot.page(&ledger, snapshot.sent_ack)?;
            let last_sent = page.changes.last().map_or(page.after, |c| c.sequence);
            let reply = sync::tls::connect_guarded(
                &command.address,
                &snapshot,
                &sync::Exchange {
                    page,
                    want_after: snapshot.received.len() as u64,
                },
                session.clone(),
            )?;
            let mut lock = vault.lock().map_err(|_| "Vault unavailable")?;
            sync::require(session(), "Session ended; received data not applied")?;
            let v = lock.as_mut().ok_or("Unlock vault first")?;
            let mut local = runtime::load_existing(v)?.ok_or("Missing personal ledger")?;
            let current = sync::load_existing(v, Some(&local))?.ok_or("Missing peer identity")?;
            current.check_session(&snapshot)?;
            let next = current.receive_reply(&reply, last_sent)?;
            next.merge_into(&mut local)?;
            sync::require(session(), "Session ended before peer commit")?;
            if next.active()?.choice == IdentityChoice::UnifyArchive {
                runtime::save(v, &local)?;
                sync::require(
                    session(),
                    "Session ended after ledger write; retry page to reconcile",
                )?;
            }
            sync::save(v, &next)?;
        }
        let mut lock = vault.lock().map_err(|_| "Vault unavailable")?;
        sync::require(session(), "Session ended")?;
        let v = lock.as_mut().ok_or("Unlock vault first")?;
        let local = runtime::load_existing(v)?.ok_or("Missing personal ledger")?;
        sync::load_existing(v, Some(&local))?
            .ok_or("Missing peer identity")?
            .status(&local)
    })
    .await
    .map_err(|_| "Peer worker failed")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_peer_scope_only_allows_local_stop_actions() {
        for action in ["identity", "approve", "sync", "listen"] {
            assert!(require_peer_scope(false, action).is_err());
            assert!(require_peer_scope(true, action).is_ok());
        }
        for action in ["cancel", "unknown"] {
            assert!(require_peer_scope(false, action).is_err());
            assert!(require_peer_scope(true, action).is_err());
        }
        for action in ["status", "revoke"] {
            assert!(require_peer_scope(false, action).is_ok());
        }
    }

    #[test]
    fn refresh_does_not_cancel_transfer_but_cancel_does() {
        let gate = Mutex::new(Sessions::default());
        let generation = begin(&gate, "listen").unwrap().0;
        assert!(begin(&gate, "unknown").is_err());
        assert_eq!(begin(&gate, "status").unwrap().0, generation);
        assert_ne!(begin(&gate, "cancel").unwrap().0, generation);
    }

    #[test]
    fn revocation_supersedes_transfer_and_cannot_be_superseded() {
        let gate = Mutex::new(Sessions::default());
        let generation = begin(&gate, "sync").unwrap().0;
        let (revoking, guard) = begin(&gate, "revoke").unwrap();
        assert_ne!(generation, revoking);
        for action in ["status", "approve", "listen", "sync", "cancel", "revoke"] {
            assert!(begin(&gate, action).is_err());
        }
        assert_eq!(gate.lock().unwrap().generation, revoking);
        drop(guard);
        assert_eq!(begin(&gate, "status").unwrap().0, revoking);
    }
}
