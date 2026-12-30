#![allow(dead_code)]
//! WhatsApp read-only watcher bridge (2026-10-15, owner-approved scope).
//!
//! The owner chose "QR reader-only watcher": the assistant READS incoming
//! WhatsApp text messages through a QR-linked WhatsApp-Web-style device
//! session (Node + Baileys sidecar in `whatsapp-bridge/bridge.mjs`) and
//! derives evidence-grounded items from them — the mail discipline of the
//! connector lane (assistant.rs). THERE IS NO SEND PATH: neither this module
//! nor the sidecar can post a message, never mind autonomous sends. Media is
//! never downloaded; read receipts are never sent; the account's own
//! outbound traffic is ignored by the sidecar.
//!
//! Session material: the sidecar emits the FULL auth-dir snapshot as one
//! base64 JSON line; the parent saves it ONLY into the encrypted assistant
//! runtime record (`AssistantRuntime.wa_session_b64`, vault) — never into a
//! prompt, never into plaintext rest. On (re)spawn the parent restores the
//! snapshot into a bridge-only runtime directory that is emptied on unlink.
//! Honest residual: while a linked session is active that directory holds
//! the live session files; it never leaves the machine and is wiped on
//! unlink.
//!
//! Line protocol (see bridge.mjs):
//!   stdout → {type:"qr",svg} | {type:"status",state,me?} |
//!            {type:"session",b64} | {type:"message",id,chat,name,ts,text} |
//!            {type:"error",note}
//!   stdin  ← {"cmd":"logout"} | {"cmd":"quit"}
use crate::assistant::AssistantRuntime;
use serde::Serialize;
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

use crate::assistant::{self, WaMessage};
use unoone_vault_core::Vault;

/// Watcher inbox cap (oldest dropped, honestly — messages queue only while
/// the model lane is blocked; a healthy sweep drains every 90 s).
const WA_INBOX_CAP: usize = 100;
/// Min seconds between automatic respawn attempts (no hot restart loop).
const AUTO_RESPAWN_COOLDOWN_SECS: u64 = 60;
/// A sidecar that dies within this window of its spawn never settled (never
/// reached a protocol state) — the 2026-10-23 live crashloop shape.
const FAST_DEATH_WINDOW_SECS: u64 = 120;
/// Auto-respawn backoff cap: each consecutive fast death doubles the base
/// cooldown (60 → 120 → 240 → 480 → 960 → 1800), so a permanently failing
/// restore cannot burn a spawn per tick forever. A clean run resets the
/// streak.
const AUTO_RESPAWN_COOLDOWN_MAX_SECS: u64 = 1800;
/// Min seconds between session-snapshot saves into the vault.
const SESSION_SAVE_THROTTLE_SECS: u64 = 15;
/// Drain sidecar stderr continuously but retain only a small tail for safe
/// crash classification. Raw stderr may contain account paths or protocol
/// data and is never surfaced or persisted.
const WA_STDERR_TAIL_BYTES: usize = 8 * 1024;
const WA_EVENT: &str = "wa-bridge-changed";
/// CREATE_NO_WINDOW: the sidecar must never flash a console on a desktop.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Bounded wait for a graceful unlink `logout` before the hard kill.
const UNLINK_GRACE_MS: u64 = 800;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WaStatus {
    /// "offline" | "connecting" | "qr" | "linked" | "logged_out" | "error"
    pub state: String,
    pub me: Option<String>,
    /// A session snapshot exists (vault and/or bridge pending).
    pub session_saved: bool,
    /// Node runtime found on this machine (spawn precondition, honest chip).
    pub node_available: bool,
    pub error_note: Option<String>,
    /// Timestamp only (never message content); lets the UI prove that the
    /// linked read-only watcher has observed inbound activity.
    #[serde(default)]
    pub last_inbound_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct WaQr {
    pub state: String,
    pub qr_svg: Option<String>,
    pub error_note: Option<String>,
    /// Set with "linked" so the dialog closes on success.
    pub me: Option<String>,
}

#[derive(Default, Clone)]
pub struct WaShared {
    state: String,
    qr_svg: Option<String>,
    me: Option<String>,
    error_note: Option<String>,
    inbox: Vec<WaMessage>,
    last_inbound_at: Option<String>,
    /// Newest session snapshot received, not yet confirmed vault-saved.
    session_pending: Option<String>,
    /// Last snapshot confirmed saved into the vault runtime record.
    session_saved: Option<String>,
    last_save_attempt: Option<Instant>,
    last_spawn_attempt: Option<Instant>,
    /// When the current sidecar spawned (fast-death accounting).
    spawn_began: Option<Instant>,
    /// Consecutive deaths within FAST_DEATH_WINDOW_SECS of their spawn; each
    /// one doubles the auto-respawn cooldown. Reset by a clean run or a link.
    fast_death_streak: u32,
    /// Set by a deliberate unlink and cleared only by a fresh "linked"
    /// status: a stale in-flight sweep must never resurrect an unlinked
    /// account by restoring a session snapshot it read before the forget.
    forgotten: bool,
}

/// Tauri managed state for the watcher. One sidecar per desktop boot; the
/// vault Arc is the canonical one (no second store, milestone §1).
pub struct WaBridge {
    shared: Arc<Mutex<WaShared>>,
    vault: Arc<Mutex<Option<Vault>>>,
    stdin_cell: Arc<Mutex<Option<std::process::ChildStdin>>>,
    child_cell: Arc<Mutex<Option<Child>>>,
    running: Arc<AtomicBool>,
}

fn lock_shared(shared: &Mutex<WaShared>) -> MutexGuard<'_, WaShared> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

/// Pure auto-restore decision, factored out for tests: in-memory proof of a
/// live link, OR the vault record's session (the only proof that survives an
/// app restart, 2026-10-23 live finding), unless a deliberate unlink left its
/// tombstone — a forget always wins over a stale in-flight sweep.
fn wa_restore_allowed(shared: &WaShared, runtime_session: bool) -> bool {
    // A persisted session is not proof of a usable link after WhatsApp has
    // explicitly logged it out. Retrying the same rejected credentials on
    // every sweep only creates a restart loop; the UI asks the owner to
    // unlink and pair again instead.
    if shared.forgotten || shared.state == "logged_out" {
        return false;
    }
    runtime_session
        || shared.session_saved.is_some()
        || shared.me.is_some()
        || shared.state == "linked"
        || shared.state == "qr"
}

fn node_available_cached() -> bool {
    static NODE_OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *NODE_OK.get_or_init(|| resolve_node().is_ok())
}

/// Auto-respawn cooldown for a given fast-death streak — factored out for
/// tests. Doubling starts at the base of 60 s and caps at 30 min.
fn auto_respawn_cooldown(streak: u32) -> Duration {
    let doublings = streak.min(5);
    Duration::from_secs(
        AUTO_RESPAWN_COOLDOWN_SECS
            .saturating_mul(1 << doublings)
            .min(AUTO_RESPAWN_COOLDOWN_MAX_SECS),
    )
}

impl WaBridge {
    pub fn new(vault: Arc<Mutex<Option<Vault>>>) -> Self {
        Self {
            shared: Arc::new(Mutex::new(WaShared {
                state: "offline".to_string(),
                ..Default::default()
            })),
            vault,
            stdin_cell: Arc::new(Mutex::new(None)),
            child_cell: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn child_alive(&self) -> bool {
        let mut guard = match self.child_cell.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        match guard.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Messages pending derivation, oldest-first, bounded (strict
    /// `ts > cursor`: at-least-once — re-delivery is absorbed by never-revive
    /// and title dedup; the cursor only advances when the model consumed a
    /// batch, so a blocked model lane keeps its backlog honestly).
    pub fn snapshot(&self, cursor: &str, max: usize) -> Vec<WaMessage> {
        let shared = lock_shared(&self.shared);
        let mut out: Vec<WaMessage> = shared
            .inbox
            .iter()
            .filter(|message| cursor.is_empty() || message.ts.as_str() > cursor)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.ts.cmp(&b.ts));
        if out.len() > max {
            out.truncate(max);
        }
        out
    }

    /// Release consumed message ids — called ONLY after phase 3 committed
    /// the WhatsApp cursor (a locked-vault mid-sweep leaves them pending).
    pub fn commit(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let mut shared = lock_shared(&self.shared);
        shared.inbox.retain(|message| !ids.contains(&message.id));
    }

    /// Auto-restore the linked watcher (owner directive: automated, least
    /// restrictions): saved session + dead worker + cooldown elapsed →
    /// respawn. Never linked → the QR link stays a user gesture. The pure
    /// test entry point does not need an AppHandle; the worker uses the
    /// event-publishing variant so mounted UI receives every state change.
    /// Cold-restart restore (2026-10-23 live finding): the in-memory shared
    /// state is empty after an app restart, so the vault record itself
    /// (`runtime.wa_session_b64`) must count as proof of a past link —
    /// otherwise the watcher never returned after a machine restart.
    #[cfg(test)]
    pub fn auto_spawn_if_linked(&self, runtime: &assistant::AssistantRuntime, vault_root: &Path) {
        self.auto_spawn_if_linked_inner(None, runtime, vault_root);
    }

    /// Runtime variant used by the assistant worker so status transitions are
    /// pushed to an already-mounted Assistant view, including restore failures.
    pub fn auto_spawn_if_linked_with_app(
        &self,
        app: &AppHandle,
        runtime: &assistant::AssistantRuntime,
        vault_root: &Path,
    ) {
        self.auto_spawn_if_linked_inner(Some(app), runtime, vault_root);
    }

    fn auto_spawn_if_linked_inner(
        &self,
        app: Option<&AppHandle>,
        runtime: &assistant::AssistantRuntime,
        vault_root: &Path,
    ) {
        if runtime.wa_session_b64.is_none() {
            return; // never linked: nothing to restore
        }
        let linked_now = {
            let shared = lock_shared(&self.shared);
            wa_restore_allowed(&shared, true)
        };
        if !linked_now {
            return;
        }
        let cooldown_ok = {
            let shared = lock_shared(&self.shared);
            shared
                .last_spawn_attempt
                .map(|t| t.elapsed() >= auto_respawn_cooldown(shared.fast_death_streak))
                .unwrap_or(true)
        };
        if !cooldown_ok || self.child_alive() {
            return;
        }
        let result = if let Some(app) = app {
            self.spawn_with_app(app, runtime, vault_root)
        } else {
            self.spawn(runtime, vault_root)
        };
        if let Err(note) = result {
            // `spawn_with_app` already publishes its failure. Keep this
            // fallback for the pure, non-UI entry point used by tests.
            if app.is_none() {
                let mut shared = lock_shared(&self.shared);
                shared.error_note = Some(note);
                shared.state = "error".to_string();
            }
        }
    }

    /// Spawn (or restore-and-spawn) the sidecar. Requires an unlocked-vault
    /// caller for the vault root; idempotent when already running. QR/status
    /// arrive asynchronously through `wa-bridge-changed` + `whatsapp_qr`.
    pub fn spawn(
        &self,
        runtime: &assistant::AssistantRuntime,
        vault_root: &Path,
    ) -> Result<(), String> {
        self.spawn_inner(None, runtime, vault_root)
    }

    /// Spawn while publishing lifecycle changes to mounted UI surfaces.
    pub fn spawn_with_app(
        &self,
        app: &AppHandle,
        runtime: &assistant::AssistantRuntime,
        vault_root: &Path,
    ) -> Result<(), String> {
        match self.spawn_inner(Some(app), runtime, vault_root) {
            Ok(()) => Ok(()),
            Err(note) => {
                let mut shared = lock_shared(&self.shared);
                shared.state = "error".to_string();
                shared.error_note = Some(note.clone());
                emit_wa(app, &shared);
                Err(note)
            }
        }
    }

    fn spawn_inner(
        &self,
        app: Option<&AppHandle>,
        runtime: &assistant::AssistantRuntime,
        vault_root: &Path,
    ) -> Result<(), String> {
        if self.child_alive() {
            return Ok(());
        }
        let bridge_mjs = resolve_bridge_asset(Some(vault_root))?;
        resolve_node()?; // honest precondition check (spawn itself uses PATH)
        let creds_dir = vault_root.join(".wa-bridge-tmp");
        std::fs::create_dir_all(&creds_dir)
            .map_err(|e| format!("bridge auth dir unavailable: {}", e))?;
        // The freshest snapshot wins: an unsaved pending beats the record.
        let session = {
            let shared = lock_shared(&self.shared);
            shared
                .session_pending
                .clone()
                .or_else(|| shared.session_saved.clone())
        };
        let session = session
            .or_else(|| runtime.wa_session_b64.clone())
            .filter(|b64| !b64.trim().is_empty());
        if let Some(b64) = session {
            let b64 = b64.trim();
            let body = serde_json::json!({ "b64": b64 });
            std::fs::write(creds_dir.join("restore.json"), body.to_string())
                .map_err(|e| format!("session restore failed: {}", e))?;
            // `wa_status_from` feeds pushed UI events and must reflect the
            // restored vault session before the sidecar emits a fresh token.
            record_restored_session(&mut lock_shared(&self.shared), b64);
        } else {
            clear_creds_dir(&creds_dir); // fresh pairing
        }

        let mut command = Command::new(resolve_node()?);
        command
            .arg(&bridge_mjs)
            .arg(&creds_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        command.creation_flags(CREATE_NO_WINDOW);
        let mut child = command
            .spawn()
            .map_err(|e| format!("bridge spawn failed: {}", e))?;
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        let stderr_reader = std::thread::spawn(move || read_bounded_stderr_tail(stderr));
        let stdin = child.stdin.take().expect("piped stdin");
        {
            let mut guard = match self.child_cell.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            *guard = Some(child);
        }
        *self.stdin_cell.lock().unwrap_or_else(|p| p.into_inner()) = Some(stdin);
        self.running.store(true, Ordering::SeqCst);

        // Publish the attempt and its timing before the reader thread starts.
        // Otherwise a fast child exit can land as offline and then be
        // overwritten by this late `connecting` assignment.
        {
            let mut shared = lock_shared(&self.shared);
            shared.state = "connecting".to_string();
            shared.qr_svg = None; // stale QR from a previous attempt must not render
            shared.error_note = None;
            shared.last_spawn_attempt = Some(Instant::now());
            shared.spawn_began = Some(Instant::now());
        }
        if let Some(app) = app {
            let shared = lock_shared(&self.shared);
            emit_wa(app, &shared);
        }

        let shared_arc = Arc::clone(&self.shared);
        let vault_arc = Arc::clone(&self.vault);
        let child_arc = Arc::clone(&self.child_cell);
        let running = Arc::clone(&self.running);
        let app = app.cloned();
        std::thread::spawn(move || {
            reader_loop(
                stdout,
                stderr_reader,
                shared_arc,
                vault_arc,
                child_arc,
                running,
                app,
            )
        });
        Ok(())
    }

    /// Unlink (forget): server-side device removal, hard kill, auth-dir
    /// wipe, vault fields cleared. If the vault is locked the local wipes
    /// still happen (and the shared-state reset gates auto-restore), but the
    /// error is returned honestly because the record survives the reboot.
    pub fn stop_and_forget(&self, app: &AppHandle) -> Result<(), String> {
        self.send_command("logout"); // best-effort server-side device removal
        std::thread::sleep(Duration::from_millis(UNLINK_GRACE_MS));
        self.running.store(false, Ordering::SeqCst);
        let child = {
            let mut guard = match self.child_cell.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            guard.take()
        };
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
        *self.stdin_cell.lock().unwrap_or_else(|p| p.into_inner()) = None;

        let vault_err = match assistant::with_task_vault(&self.vault, |vault, root| {
            let mut runtime = assistant::load_dedup_assistant_runtime(root, vault);
            runtime.wa_session_b64 = None;
            runtime.wa_me = None;
            assistant::save_assistant_runtime(vault, &mut runtime)?;
            Ok(root.to_path_buf())
        }) {
            Ok(root) => {
                clear_creds_dir(&root.join(".wa-bridge-tmp"));
                None
            }
            Err(e) => Some(e),
        };
        {
            let mut shared = lock_shared(&self.shared);
            shared.state = "offline".to_string();
            shared.qr_svg = None;
            shared.me = None;
            shared.error_note = None;
            shared.inbox.clear(); // the removed account's mail must not resurface
            shared.last_inbound_at = None;
            shared.session_pending = None;
            shared.session_saved = None;
            shared.forgotten = true; // no sweep may resurrect the unlinked account
            shared.last_spawn_attempt = Some(Instant::now());
        }
        let shared = lock_shared(&self.shared);
        emit_wa(app, &shared);
        if let Some(e) = vault_err {
            return Err(format!(
                "vault not writable — session record still saved; unlock and unlink again ({})",
                e
            ));
        }
        Ok(())
    }

    fn send_command(&self, cmd: &str) {
        let mut guard = match self.stdin_cell.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        if let Some(stdin) = guard.as_mut() {
            let _ = writeln!(stdin, "{}", serde_json::json!({ "cmd": cmd }));
            let _ = stdin.flush();
        }
    }

    /// The panel-facing status (vault truth folded in; no QR in this reply).
    pub fn status(&self) -> WaStatus {
        // Local forget holds the vault before shared. Never wait for the vault
        // with shared held: take an owned snapshot and release the guard first.
        let mut status = {
            let shared = lock_shared(&self.shared);
            wa_status_from(&shared)
        };
        if !status.session_saved {
            status.session_saved = {
                let guard = match self.vault.lock() {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
                match guard.as_ref().filter(|vault| vault.is_unlocked()) {
                    Some(vault) => {
                        let runtime = assistant::get_assistant_runtime(vault.vault_root(), vault);
                        runtime.wa_session_b64.is_some()
                    }
                    None => false,
                }
            };
        }
        status
    }

    /// The QR-dialog poll reply (QR image bytes ride ONLY here — never into
    /// a prompt, never into a log).
    pub fn qr(&self) -> WaQr {
        let shared = lock_shared(&self.shared);
        WaQr {
            state: shared.state.clone(),
            qr_svg: shared.qr_svg.clone(),
            error_note: shared.error_note.clone(),
            me: shared.me.clone(),
        }
    }
}

fn wa_status_from(shared: &WaShared) -> WaStatus {
    WaStatus {
        state: shared.state.clone(),
        me: shared.me.clone(),
        session_saved: shared.session_saved.is_some() || shared.session_pending.is_some(),
        node_available: node_available_cached(),
        error_note: shared.error_note.clone(),
        last_inbound_at: shared.last_inbound_at.clone(),
    }
}

fn record_restored_session(shared: &mut WaShared, session: &str) {
    shared.session_saved = Some(session.to_string());
}

fn emit_wa(app: &AppHandle, shared: &WaShared) {
    let _ = app.emit(WA_EVENT, wa_status_from(shared));
}

fn emit_wa_status(app: &AppHandle, status: WaStatus) {
    let _ = app.emit(WA_EVENT, status);
}

/// The reader loop: one line at a time until EOF (child gone), then an
/// honest state landing (linked survives; anything in-flight → offline with
/// a spawn cooldown, which the next sweep's auto-restore consumes).
fn reader_loop(
    stdout: std::process::ChildStdout,
    stderr_reader: std::thread::JoinHandle<String>,
    shared_arc: Arc<Mutex<WaShared>>,
    vault_arc: Arc<Mutex<Option<Vault>>>,
    child_arc: Arc<Mutex<Option<Child>>>,
    running: Arc<AtomicBool>,
    app: Option<AppHandle>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break, // EOF — the sidecar is gone
            Ok(_) => {
                let before = wa_status_from(&lock_shared(&shared_arc));
                if !handle_bridge_line(line.trim_end(), &shared_arc, &vault_arc) {
                    break;
                }
                let after = wa_status_from(&lock_shared(&shared_arc));
                if before != after {
                    if let Some(app) = app.as_ref() {
                        emit_wa_status(app, after);
                    }
                }
            }
            Err(_) => break,
        }
    }
    let exit_code = child_arc
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take()
        .and_then(|mut child| child.wait().ok())
        .and_then(|status| status.code()); // reap; no zombie
    let stderr_tail = stderr_reader.join().unwrap_or_default();
    if running.swap(false, Ordering::SeqCst) {
        let status = {
            let mut shared = lock_shared(&shared_arc);
            if let Some(diagnostic) = sidecar_exit_diagnostic(exit_code, &stderr_tail) {
                shared.error_note = Some(match shared.error_note.take() {
                    Some(protocol_note) => format!("{protocol_note}; {diagnostic}"),
                    None => diagnostic,
                });
            }
            record_sidecar_exit(&mut shared);
            wa_status_from(&shared)
        };
        if let Some(app) = app.as_ref() {
            emit_wa_status(app, status);
        }
    }
}

/// Continuously drain stderr so a noisy sidecar cannot block on a full pipe.
/// The bounded tail is inspected only for broad error categories; raw text is
/// never written to disk, returned to the UI, or copied into the model prompt.
fn read_bounded_stderr_tail(stderr: ChildStderr) -> String {
    let mut reader = BufReader::new(stderr);
    let mut tail = Vec::with_capacity(WA_STDERR_TAIL_BYTES);
    let mut chunk = [0u8; 1024];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                tail.extend_from_slice(&chunk[..read]);
                if tail.len() > WA_STDERR_TAIL_BYTES {
                    let excess = tail.len() - WA_STDERR_TAIL_BYTES;
                    tail.drain(..excess);
                }
            }
        }
    }
    String::from_utf8_lossy(&tail).into_owned()
}

/// Return a non-sensitive exit summary. Only fixed category labels and the
/// numeric process exit code cross into the UI status; stderr contents never
/// do, because a third-party connector can print paths or account material.
fn sidecar_exit_diagnostic(exit_code: Option<i32>, stderr: &str) -> Option<String> {
    let lower = stderr.to_ascii_lowercase();
    let category = if lower.contains("err_module_not_found")
        || lower.contains("cannot find module")
        || lower.contains("cannot find package")
    {
        Some("Node could not resolve a required package")
    } else if lower.contains("err_require_esm") || lower.contains("err_module_not_supported") {
        Some("Node reported a module-format incompatibility")
    } else if lower.contains("eacces") || lower.contains("permission denied") {
        Some("Node reported a permission error")
    } else if lower.contains("syntaxerror") {
        Some("Node reported a startup syntax error")
    } else if !stderr.trim().is_empty() {
        Some("Node emitted a startup diagnostic")
    } else {
        None
    };

    match (exit_code, category) {
        (Some(code), Some(category)) => Some(format!("sidecar exit code {code}; {category}")),
        (Some(code), None) => Some(format!("sidecar exit code {code}")),
        (None, Some(category)) => Some(format!("sidecar ended without an exit code; {category}")),
        (None, None) => None,
    }
}

// A new watcher publishes `connecting` before its reader starts. Until then,
// trailing events from a stopped watcher cannot reopen monitoring.
fn monitoring_closed(shared: &WaShared) -> bool {
    shared.state == "logged_out" || (shared.forgotten && shared.state == "offline")
}

/// Record an unexpected sidecar exit without hiding it behind the saved-link
/// state. The persisted session remains available for bounded auto-restore,
/// while an explicit logout requires a fresh pairing instead of a retry loop.
fn record_sidecar_exit(shared: &mut WaShared) {
    if shared.forgotten && shared.state == "offline" {
        return;
    }
    let logged_out = shared.state == "logged_out";
    let fast = shared
        .spawn_began
        .map(|began| began.elapsed() < Duration::from_secs(FAST_DEATH_WINDOW_SECS))
        .unwrap_or(true);
    shared.last_spawn_attempt = Some(Instant::now());

    if logged_out {
        shared.error_note = Some(
            "WhatsApp logged out this linked session; unlink it and scan a new QR code to resume."
                .to_string(),
        );
        shared.spawn_began = None;
        return;
    }

    if fast {
        shared.fast_death_streak = shared.fast_death_streak.saturating_add(1);
    } else {
        shared.fast_death_streak = 0;
    }
    let retry_secs = auto_respawn_cooldown(shared.fast_death_streak).as_secs();
    let detail = shared.error_note.take().unwrap_or_else(|| {
        if fast {
            "WhatsApp sidecar exited shortly after starting".to_string()
        } else {
            "WhatsApp sidecar disconnected unexpectedly".to_string()
        }
    });
    let crash_loop = if shared.fast_death_streak >= 2 {
        format!("after {} consecutive quick exits", shared.fast_death_streak)
    } else {
        String::new()
    };
    // A cooldown is not a scheduled retry: restore also requires a saved link.
    let suffix = if crash_loop.is_empty() {
        format!("automatic retry cooldown: {retry_secs} s")
    } else {
        format!("{crash_loop}; automatic retry cooldown: {retry_secs} s")
    };
    shared.state = "error".to_string();
    shared.error_note = Some(format!("{detail}; {suffix}"));
    shared.spawn_began = None;
}

/// Parse ONE sidecar protocol line. Pure apart from the state/vault
/// mutation — the unit tests drive this directly. Always `true` (the watcher
/// never closes the connection from this side; EOF does).
pub fn handle_bridge_line(
    line: &str,
    shared_arc: &Arc<Mutex<WaShared>>,
    vault_arc: &Arc<Mutex<Option<Vault>>>,
) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
        return true; // non-protocol noise (e.g. a stray warning): ignored
    };
    let field = |name: &str| -> Option<String> {
        value
            .get(name)
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    match field("type").unwrap_or_default().as_str() {
        "qr" => {
            if let Some(svg) = field("svg") {
                let mut shared = lock_shared(shared_arc);
                if monitoring_closed(&shared) {
                    return true;
                }
                shared.state = "qr".to_string();
                shared.qr_svg = Some(svg);
                shared.error_note = None;
            }
        }
        "status" => {
            let state = field("state").unwrap_or_else(|| "error".to_string());
            let me = field("me");
            let mut shared = lock_shared(shared_arc);
            if monitoring_closed(&shared) {
                return true;
            }
            let was_qr = shared.state == "qr";
            shared.state = state;
            if shared.state == "logged_out" {
                // Drop only pending watcher data, not persisted local history.
                shared.inbox.clear();
                shared.last_inbound_at = None;
            }
            if shared.state == "linked" {
                shared.me = me.or(shared.me.clone());
                shared.forgotten = false; // a fresh link re-arms auto-restore
                shared.fast_death_streak = 0; // a settled sidecar resets backoff
                if was_qr {
                    shared.qr_svg = None; // consumed
                }
            } else {
                shared.me = me;
            }
            shared.error_note = None;
        }
        "session" => {
            if let Some(b64) = field("b64") {
                {
                    let mut shared = lock_shared(shared_arc);
                    shared.session_pending = Some(b64);
                }
                save_session(vault_arc, shared_arc);
            }
        }
        "message" => {
            let message = WaMessage {
                id: assistant::clip(&field("id").unwrap_or_default(), 120),
                chat: assistant::clip(&field("chat").unwrap_or_default(), 60),
                name: assistant::clip(&field("name").unwrap_or_default(), 60),
                ts: assistant::clip(&field("ts").unwrap_or_default(), 40),
                text: assistant::clip(&field("text").unwrap_or_default(), 800),
            };
            if message.id.is_empty() || message.text.is_empty() || message.ts.is_empty() {
                return true; // unusable line: skipped, watcher keeps running
            }
            let mut shared = lock_shared(shared_arc);
            if shared.forgotten || shared.state == "logged_out" {
                return true;
            }
            if !shared.inbox.iter().any(|m| m.id == message.id) {
                if shared
                    .last_inbound_at
                    .as_deref()
                    .map(|previous| message.ts.as_str() > previous)
                    .unwrap_or(true)
                {
                    shared.last_inbound_at = Some(message.ts.clone());
                }
                shared.inbox.push(message);
                if shared.inbox.len() > WA_INBOX_CAP {
                    let excess = shared.inbox.len() - WA_INBOX_CAP;
                    shared.inbox.drain(0..excess); // oldest dropped (honest cap)
                }
            }
        }
        "error" => {
            if let Some(note) = field("note") {
                let mut shared = lock_shared(shared_arc);
                if monitoring_closed(&shared) {
                    return true;
                }
                shared.error_note = Some(assistant::clip(&note, 200));
            }
        }
        _ => {}
    }
    true
}

fn finish_session_save(shared: &mut WaShared, saved: String) {
    if shared.session_pending.as_deref() == Some(saved.as_str()) {
        shared.session_pending = None;
        shared.session_saved = Some(saved);
    }
}

#[cfg(test)]
#[test]
fn late_save_does_not_restore_forgotten_or_replaced_session() {
    let mut shared = WaShared::default();
    finish_session_save(&mut shared, "old".into());
    assert!(shared.session_saved.is_none());
    shared.session_pending = Some("new".into());
    finish_session_save(&mut shared, "old".into());
    assert!(shared.session_saved.is_none());
    assert_eq!(shared.session_pending.as_deref(), Some("new"));
    finish_session_save(&mut shared, "new".into());
    assert_eq!(shared.session_saved.as_deref(), Some("new"));
}

/// Save the pending session snapshot into the encrypted assistant runtime
/// record. The pending snapshot is cleared only if it is STILL the one that
/// was saved (a newer event may have replaced it mid-save). Throttled —
/// Baileys fires cred updates often; the vault has better things to do.
fn save_session(vault_arc: &Arc<Mutex<Option<Vault>>>, shared_arc: &Arc<Mutex<WaShared>>) {
    let save_now = {
        let mut shared = lock_shared(shared_arc);
        let throttled = shared
            .last_save_attempt
            .map(|t| t.elapsed() < Duration::from_secs(SESSION_SAVE_THROTTLE_SECS))
            .unwrap_or(false);
        if throttled {
            None
        } else {
            shared.last_save_attempt = Some(Instant::now());
            shared.session_pending.clone()
        }
    };
    let Some(b64) = save_now else { return };
    let save = assistant::with_task_vault(vault_arc, |vault, root| {
        let runtime_now = assistant::load_dedup_assistant_runtime(root, vault);
        let mut runtime = runtime_now;
        // A local forget may have cleared the pending snapshot while we waited
        // for the vault. Do not write it back or revive a replaced link.
        runtime.wa_me = {
            let shared = lock_shared(shared_arc);
            if shared.session_pending.as_deref() != Some(b64.as_str()) {
                return Err("Session snapshot superseded".into());
            }
            shared.me.clone()
        };
        runtime.wa_session_b64 = Some(b64.clone());
        assistant::save_assistant_runtime(vault, &mut runtime)
    });
    if save.is_ok() {
        let mut shared = lock_shared(shared_arc);
        finish_session_save(&mut shared, b64);
    }
}

/// Wipe every file in the bridge auth dir (unlink path — no plaintext
/// session rest).
pub(crate) fn clear_creds_dir(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Where `bridge.mjs` lives: env override → beside the exe → the launcher
/// runtime tree (`<root>/RUNTIMES/WINDOWS/WHATSAPP/whatsapp-bridge`) — the
/// llama-server resolution shape.
pub fn resolve_bridge_asset(vault_root: Option<&Path>) -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(override_dir) = std::env::var("UNOONE_WHATSAPP_BRIDGE") {
        let dir = PathBuf::from(override_dir.trim());
        candidates.push(dir.join("bridge.mjs"));
    }
    if let Some(root) = vault_root {
        candidates.push(
            root.join("RUNTIMES")
                .join("WINDOWS")
                .join("WHATSAPP")
                .join("whatsapp-bridge")
                .join("bridge.mjs"),
        );
    }
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        candidates.push(exe_dir.join("whatsapp-bridge").join("bridge.mjs"));
    }
    let source_dir = std::env::current_dir()
        .ok()
        .map(|cwd| cwd.join("whatsapp-bridge").join("bridge.mjs"));
    if let Some(source) = source_dir {
        candidates.push(source);
    }
    if let Some(found) = candidates.into_iter().find(|candidate| candidate.is_file()) {
        return Ok(found);
    }
    Err("whatsapp-bridge assets not found (staging gap: no bridge next to the exe)".to_string())
}

/// Node runtime: env override → `node` on PATH (spawn probe). Returns the
/// program name/path to spawn.
pub fn resolve_node() -> Result<PathBuf, String> {
    if let Ok(override_node) = std::env::var("UNOONE_NODE_EXE") {
        let candidate = PathBuf::from(override_node.trim());
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let probe = |name: &str| -> bool {
        Command::new(name)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .status()
            .is_ok()
    };
    for name in ["node.exe", "node"] {
        if probe(name) {
            return Ok(PathBuf::from(name));
        }
    }
    Err("Node runtime not found on this machine — the WhatsApp watcher needs Node".to_string())
}

// ---------------------------------------------------------------------------
// Tauri commands (registered in main.rs)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn whatsapp_status(app: AppHandle) -> WaStatus {
    let bridge = app.state::<WaBridge>();
    bridge.status()
}

/// The "Link WhatsApp" gesture: needs the vault unlocked (session material),
/// spawns the sidecar, and the QR arrives through `wa-bridge-changed`/
/// `whatsapp_qr`. NOTE: never auto-runs on a fresh install — pairing is a
/// user gesture (the auto path only RESTORES an already-linked session).
#[tauri::command]
pub async fn whatsapp_link(app: AppHandle) -> Result<WaStatus, String> {
    // The vault reads/writes run on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let bridge = app.state::<WaBridge>();
    let vault_arc = bridge.vault.clone();
    let settled: Result<(AssistantRuntime, std::path::PathBuf), String> =
        tauri::async_runtime::spawn_blocking(
            move || -> Result<(AssistantRuntime, std::path::PathBuf), String> {
                let runtime = assistant::with_task_vault(
                    &vault_arc,
                    |vault: &mut Vault, root: &std::path::Path| {
                        Ok(assistant::load_dedup_assistant_runtime(root, vault))
                    },
                )?;
                let vault_root =
                    assistant::with_task_vault(&vault_arc, |_, root| Ok(root.to_path_buf()))?;
                Ok((runtime, vault_root))
            },
        )
        .await
        .map_err(|e| format!("WhatsApp link worker failed: {e}"))?;
    let (runtime, vault_root) = settled?;
    bridge.spawn_with_app(&app, &runtime, &vault_root)?;
    // An unsaved snapshot from a just-relinked session flushes immediately
    // (the throttle would otherwise sit on it for up to 15 s).
    {
        let mut shared = lock_shared(&bridge.shared);
        shared.last_save_attempt = None;
    }
    // save_session takes the vault lock — flush off-thread as well.
    let vault_arc = bridge.vault.clone();
    let shared_arc = bridge.shared.clone();
    tauri::async_runtime::spawn_blocking(move || {
        save_session(&vault_arc, &shared_arc); // flush (no-op when nothing pending)
    })
    .await
    .map_err(|e| format!("WhatsApp link flush worker failed: {e}"))?;
    let shared = lock_shared(&bridge.shared);
    emit_wa(&app, &shared);
    Ok(wa_status_from(&shared))
}

/// QR-dialog poll (the dialog calls this ~1×/s while open; the SVG is ours,
/// rendered by our own sidecar for OUR linked device — never a third party).
#[tauri::command]
pub fn whatsapp_qr(app: AppHandle) -> WaQr {
    let bridge = app.state::<WaBridge>();
    bridge.qr()
}

/// Forget the session entirely (server-side device removal + local wipe).
#[tauri::command]
pub fn whatsapp_unlink(app: AppHandle) -> Result<WaStatus, String> {
    let bridge = app.state::<WaBridge>();
    bridge.stop_and_forget(&app)?;
    let shared = lock_shared(&bridge.shared);
    Ok(wa_status_from(&shared))
}

// Local owner review has no dependency on node, QR, bridge status, or logout.
fn local_wa_view(runtime: &AssistantRuntime, epoch: u64) -> serde_json::Value {
    use sha2::{Digest, Sha256};
    let revision = format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(
                epoch,
                &runtime.record_id,
                &runtime.wa_recent_lines,
                &runtime.wa_me,
                &runtime.wa_session_b64,
            ))
            .expect("strings and epoch serialize")
        )
    );
    let lines: Vec<_> = runtime
        .wa_recent_lines
        .iter()
        .rev()
        .take(assistant::WA_RECENT_LINES_CAP)
        .map(|line| assistant::redact_key_shapes(&assistant::clip(line, 400)))
        .collect();
    serde_json::json!({"revision": revision, "lines": lines,
        "saved": runtime.wa_session_b64.is_some() || runtime.wa_me.is_some(),
        "active": runtime.enabled && !runtime.paused})
}

fn edit_local_wa(
    runtime: &mut AssistantRuntime,
    action: &str,
    confirmed: bool,
    revision: &str,
    epoch: u64,
) -> Result<(), String> {
    if !confirmed
        || revision.is_empty()
        || local_wa_view(runtime, epoch)["revision"] != revision
        || runtime.record_id.is_empty()
        || (runtime.enabled && !runtime.paused)
    {
        return Err("Pause Assistant and confirm again against current history".into());
    }
    match action {
        "clear" if !runtime.wa_recent_lines.is_empty() => runtime.wa_recent_lines.clear(),
        "forget" if runtime.wa_session_b64.is_some() || runtime.wa_me.is_some() => {
            runtime.wa_session_b64 = None;
            runtime.wa_me = None;
        }
        _ => return Err("No matching local change".into()),
    }
    Ok(())
}

#[tauri::command]
pub async fn whatsapp_local_review(
    window: tauri::WebviewWindow,
    app: AppHandle,
    action: String,
    confirmed: bool,
    revision: String,
) -> Result<serde_json::Value, String> {
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    let desktop = app.state::<crate::DesktopVaultState>();
    let epoch = desktop.lock_epoch.load(Ordering::SeqCst);
    let vault_arc = desktop.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        assistant::with_task_vault(&vault_arc, |vault, root| {
            let current = || {
                epoch
                    == app
                        .state::<crate::DesktopVaultState>()
                        .lock_epoch
                        .load(Ordering::SeqCst)
            };
            if !current() {
                return Err("Vault changed".into());
            }
            let mut runtime = assistant::get_assistant_runtime(root, vault);
            if action != "review" {
                let bridge = app.state::<WaBridge>();
                if bridge.running.load(Ordering::SeqCst) || bridge.child_alive() {
                    return Err("Stop the live watcher before local changes".into());
                }
                edit_local_wa(&mut runtime, &action, confirmed, &revision, epoch)?;
                if !current() {
                    return Err("Vault changed".into());
                }
                assistant::save_assistant_runtime(vault, &mut runtime)?;
                if action == "forget" {
                    *lock_shared(&bridge.shared) = WaShared {
                        forgotten: true,
                        state: "offline".into(),
                        ..Default::default()
                    };
                }
            }
            let view = local_wa_view(&runtime, epoch);
            if !current() {
                return Err("Vault changed".into());
            }
            Ok(view)
        })
    })
    .await
    .map_err(|_| "Local history worker unavailable")?
}

#[cfg(test)]
#[test]
fn local_history_requires_fresh_confirmation_and_preserves_other_scope() {
    let mut r = AssistantRuntime::default();
    r.record_id = "fixture".into();
    r.paused = true;
    r.wa_session_b64 = Some("private-fixture".into());
    r.wa_recent_lines.push("sample".into());
    let view = local_wa_view(&r, 1);
    assert!(!view.to_string().contains("private-fixture"));
    let rev = view["revision"].as_str().unwrap();
    r.enabled = true;
    r.paused = false;
    assert!(edit_local_wa(&mut r, "clear", true, rev, 1).is_err());
    r.paused = true;
    assert!(edit_local_wa(&mut r, "clear", false, rev, 1).is_err());
    assert!(edit_local_wa(&mut r, "clear", true, rev, 2).is_err());
    edit_local_wa(&mut r, "forget", true, rev, 1).unwrap();
    assert_eq!(r.wa_recent_lines.len(), 1);
    assert!(r.wa_session_b64.is_none());
    assert!(edit_local_wa(&mut r, "clear", true, rev, 1).is_err());
    let latest = local_wa_view(&r, 1);
    edit_local_wa(
        &mut r,
        "clear",
        true,
        latest["revision"].as_str().unwrap(),
        1,
    )
    .unwrap();
    assert!(r.wa_recent_lines.is_empty());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::AssistantRuntime;

    fn shared() -> Arc<Mutex<WaShared>> {
        Arc::new(Mutex::new(WaShared {
            state: "offline".to_string(),
            ..Default::default()
        }))
    }

    fn vault_ok() -> Arc<Mutex<Option<Vault>>> {
        Arc::new(Mutex::new(None)) // bridge lines must never NEED the vault
    }

    #[test]
    fn qr_line_sets_state_and_image() {
        let shared = shared();
        handle_bridge_line(
            r#"{"type":"qr","svg":"<svg xmlns=\"x\"/>"}"#,
            &shared,
            &vault_ok(),
        );
        let s = shared.lock().unwrap();
        assert_eq!(s.state, "qr");
        assert!(s.qr_svg.as_deref().unwrap().contains("<svg"));
    }

    #[test]
    fn linked_clears_qr_and_sets_me() {
        let shared = shared();
        handle_bridge_line(r#"{"type":"qr","svg":"<svg/>"}"#, &shared, &vault_ok());
        handle_bridge_line(
            r#"{"type":"status","state":"linked","me":"1234@s.whatsapp.net"}"#,
            &shared,
            &vault_ok(),
        );
        let s = shared.lock().unwrap();
        assert_eq!(s.state, "linked");
        assert_eq!(s.me.as_deref(), Some("1234@s.whatsapp.net"));
        assert!(s.qr_svg.is_none(), "a consumed QR must not linger");
    }

    #[test]
    fn backoff_doubles_per_fast_death_and_caps_at_30_min() {
        assert_eq!(auto_respawn_cooldown(0), Duration::from_secs(60));
        assert_eq!(auto_respawn_cooldown(1), Duration::from_secs(120));
        assert_eq!(auto_respawn_cooldown(2), Duration::from_secs(240));
        assert_eq!(auto_respawn_cooldown(3), Duration::from_secs(480));
        assert_eq!(auto_respawn_cooldown(4), Duration::from_secs(960));
        // 60 * 2^5 = 1920 exceeds the cap — clamped, never grows past 30 min.
        assert_eq!(auto_respawn_cooldown(5), Duration::from_secs(1800));
        assert_eq!(auto_respawn_cooldown(99), Duration::from_secs(1800));
    }

    #[test]
    fn sidecar_exit_diagnostic_reports_safe_category_without_echoing_stderr() {
        let raw = "Error [ERR_MODULE_NOT_FOUND]: Cannot find package 'private-package' from C:\\Users\\alexa\\AppData\\Local\\UnoOne\\.wa-bridge-tmp";
        let note = sidecar_exit_diagnostic(Some(1), raw).expect("exit must be visible");
        assert_eq!(
            note,
            "sidecar exit code 1; Node could not resolve a required package"
        );
        assert!(!note.contains("private-package"));
        assert!(!note.contains("alexa"));
    }

    #[test]
    fn sidecar_exit_code_is_reported_when_stderr_is_empty() {
        assert_eq!(
            sidecar_exit_diagnostic(Some(17), ""),
            Some("sidecar exit code 17".to_string())
        );
        assert_eq!(sidecar_exit_diagnostic(None, ""), None);
    }

    #[test]
    fn fast_sidecar_exit_is_reported_with_its_retry_delay() {
        let mut shared = WaShared {
            state: "connecting".to_string(),
            spawn_began: Some(Instant::now()),
            error_note: Some("bridge failed: auth restore rejected".to_string()),
            ..Default::default()
        };

        record_sidecar_exit(&mut shared);

        assert_eq!(shared.state, "error");
        assert_eq!(shared.fast_death_streak, 1);
        let note = shared
            .error_note
            .as_deref()
            .expect("exit detail is retained");
        assert!(note.contains("auth restore rejected"));
        assert!(note.contains("automatic retry cooldown: 120 s"));
    }

    #[test]
    fn repeated_fast_sidecar_exits_surface_the_backoff_instead_of_idle() {
        let mut shared = WaShared {
            state: "connecting".to_string(),
            spawn_began: Some(Instant::now()),
            ..Default::default()
        };
        record_sidecar_exit(&mut shared);

        shared.state = "connecting".to_string();
        shared.spawn_began = Some(Instant::now());
        shared.error_note = None; // a new spawn clears the previous receipt
        record_sidecar_exit(&mut shared);

        assert_eq!(shared.state, "error");
        assert_eq!(shared.fast_death_streak, 2);
        let note = shared.error_note.as_deref().expect("crash loop is visible");
        assert!(note.contains("2 consecutive quick exits"));
        assert!(note.contains("automatic retry cooldown: 240 s"));
    }

    #[test]
    fn logged_out_session_does_not_enter_the_auto_restore_loop() {
        let logged_out = WaShared {
            state: "logged_out".to_string(),
            ..Default::default()
        };
        assert!(!wa_restore_allowed(&logged_out, true));

        let mut exit_state = logged_out;
        record_sidecar_exit(&mut exit_state);
        assert_eq!(exit_state.state, "logged_out");
        assert!(exit_state
            .error_note
            .as_deref()
            .unwrap_or_default()
            .contains("scan a new QR code"));
    }

    #[test]
    fn linked_status_resets_the_fast_death_streak() {
        let shared = shared();
        {
            let mut s = shared.lock().unwrap();
            s.fast_death_streak = 5;
            s.error_note = Some("previous crashloop note".to_string());
        }
        handle_bridge_line(
            r#"{"type":"status","state":"linked","me":"1@s.whatsapp.net"}"#,
            &shared,
            &vault_ok(),
        );
        let s = shared.lock().unwrap();
        assert_eq!(s.fast_death_streak, 0, "a settled sidecar resets backoff");
    }

    #[test]
    fn message_line_becomes_bounded_inbox_dedupe() {
        let shared = shared();
        for _ in 0..3 {
            handle_bridge_line(
                r#"{"type":"message","id":"wa:abc@s.whatsapp.net:K1","chat":"abc@s.whatsapp.net","name":"D","ts":"2026-10-15T10:00:00.000Z","text":"send files tomorrow 9 am"}"#,
                &shared,
                &vault_ok(),
            );
        }
        let s = shared.lock().unwrap();
        assert_eq!(s.inbox.len(), 1, "an id dedupes itself");
        assert_eq!(s.inbox[0].text, "send files tomorrow 9 am");
    }

    #[test]
    fn inbound_message_updates_status_without_exposing_message_text() {
        let shared = shared();
        let before = wa_status_from(&shared.lock().unwrap());
        handle_bridge_line(
            r#"{"type":"message","id":"wa:x:m1","chat":"x","name":"Ada","ts":"2026-12-03T10:11:12.000Z","text":"private message text"}"#,
            &shared,
            &vault_ok(),
        );
        let after = wa_status_from(&shared.lock().unwrap());

        assert_ne!(before, after, "reader_loop will publish a status event");
        assert_eq!(
            after.last_inbound_at.as_deref(),
            Some("2026-12-03T10:11:12.000Z")
        );
        let status_json = serde_json::to_string(&after).unwrap();
        assert!(!status_json.contains("private message text"));
    }

    #[test]
    fn inbox_cap_drops_oldest() {
        let shared = shared();
        for n in 0..(WA_INBOX_CAP + 5) {
            let line = format!(
                r#"{{"type":"message","id":"wa:x:m{n}","chat":"x","name":"","ts":"2026-10-15T10:{:02}:{:02}.000Z","text":"t{n}"}}"#,
                (n % 60),
                n % 60
            );
            handle_bridge_line(&line, &shared, &vault_ok());
        }
        let s = shared.lock().unwrap();
        assert_eq!(s.inbox.len(), WA_INBOX_CAP);
        assert!(s.inbox[0].text.ends_with("5"), "oldest dropped honestly");
        assert!(s.inbox.last().unwrap().text.ends_with("104"));
    }

    #[test]
    fn useless_message_lines_are_skipped() {
        let shared = shared();
        handle_bridge_line(
            r#"{"type":"message","id":"wa:x:m0","chat":"","name":"","ts":"","text":""}"#,
            &shared,
            &vault_ok(),
        );
        handle_bridge_line(r#"not-json-at-all"#, &shared, &vault_ok());
        let s = shared.lock().unwrap();
        assert!(s.inbox.is_empty());
        assert_eq!(s.state, "offline");
    }

    #[test]
    fn snapshot_filters_by_cursor_and_commit_releases() {
        let bridge = WaBridge::new(vault_ok());
        for (ts, text) in [
            ("2026-10-15T10:00:00.000Z", "a"),
            ("2026-10-15T11:00:00.000Z", "b"),
            ("2026-10-15T12:00:00.000Z", "c"),
        ] {
            let line = format!(
                r#"{{"type":"message","id":"wa:x:{t}","chat":"x","name":"","ts":"{t}","text":"{text}"}}"#,
                t = ts,
                text = text
            );
            handle_bridge_line(&line, &bridge.shared, &vault_ok());
        }
        // Strict cursor: everything after 10:00, oldest-first, capped.
        let batch = bridge.snapshot("2026-10-15T10:00:00.000Z", 1);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].text, "b", "oldest-first wins the cap");
        // No cursor: everything, again oldest-first.
        let all = bridge.snapshot("", 100);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].text, "a");
        assert_eq!(all[2].text, "c");
        // Commit releases exactly the consumed ids.
        bridge.commit(&[all[0].id.clone(), all[1].id.clone()]);
        let rest = bridge.snapshot("", 100);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].text, "c");
    }

    #[test]
    fn never_linked_auto_spawn_refuses() {
        // Vault is None: with_task_vault errors — but auto_spawn must return
        // BEFORE touching the vault when no session was ever saved.
        let bridge = WaBridge::new(vault_ok());
        let runtime = AssistantRuntime::default();
        bridge.auto_spawn_if_linked(&runtime, Path::new("."));
        assert!(!bridge.child_alive());
        let s = bridge.shared.lock().unwrap();
        assert_eq!(s.state, "offline");
        assert!(s.error_note.is_none(), "no error on an honest no-op");
    }

    #[test]
    fn cold_restart_session_in_vault_record_restores() {
        // 2026-10-23 live finding: after an app restart the in-memory shared
        // state is empty (state "offline", nothing saved/linked), but the
        // vault record still holds the linked session — the vault record
        // alone must open the auto-restore gate, or the watcher never came
        // back after a machine restart despite the panel's own wording.
        let fresh_after_restart = WaShared {
            state: "offline".to_string(),
            ..Default::default()
        };
        assert!(
            wa_restore_allowed(&fresh_after_restart, true),
            "a vault-record session is proof of a past link"
        );
        // Never-linked shape: no record, nothing in memory → closed.
        assert!(!wa_restore_allowed(&fresh_after_restart, false));
    }

    #[test]
    fn restored_session_is_visible_in_status_before_reader_events_arrive() {
        let mut shared = WaShared {
            state: "connecting".to_string(),
            ..Default::default()
        };
        record_restored_session(&mut shared, "restored-session");

        let status = wa_status_from(&shared);
        assert!(status.session_saved);
        assert_eq!(status.state, "connecting");
    }

    #[test]
    fn forget_tombstone_blocks_restore_even_with_everything_else_true() {
        // A deliberate unlink must win over a stale in-flight sweep that read
        // the session before the forget: no in-memory proof and no vault
        // record makes a bridge spawn.
        let mut shared = WaShared {
            state: "offline".to_string(),
            ..Default::default()
        };
        assert!(wa_restore_allowed(&shared, true));
        shared.forgotten = true;
        assert!(!wa_restore_allowed(&shared, true), "tombstone wins");
        let mut live_linked = shared.clone(); // tombstoned, memory says linked
        live_linked.state = "linked".to_string();
        live_linked.me = Some("me@w".to_string());
        live_linked.session_saved = Some("c2Vzc2lvbg==".to_string());
        assert!(
            !wa_restore_allowed(&live_linked, true),
            "a forget always wins over a stale in-flight sweep"
        );
    }

    #[test]
    fn terminal_monitoring_drops_late_events_and_pending_messages() {
        let shared = shared();
        let vault = vault_ok();
        let message = r#"{"type":"message","id":"1","ts":"1","text":"fixture"}"#;
        handle_bridge_line(message, &shared, &vault);
        assert_eq!(lock_shared(&shared).inbox.len(), 1);
        handle_bridge_line(r#"{"type":"status","state":"logged_out"}"#, &shared, &vault);
        for state in ["logged_out", "offline"] {
            if state == "offline" {
                *lock_shared(&shared) = WaShared {
                    forgotten: true,
                    state: state.into(),
                    ..Default::default()
                };
            }
            for event in [
                message,
                r#"{"type":"status","state":"linked"}"#,
                r#"{"type":"status","state":"offline"}"#,
                r#"{"type":"error","note":"late"}"#,
            ] {
                handle_bridge_line(event, &shared, &vault);
            }
            let mut s = lock_shared(&shared);
            assert!(s.inbox.is_empty());
            assert!(s.last_inbound_at.is_none());
            assert!(s.error_note.is_none());
            record_sidecar_exit(&mut s);
            assert_eq!(s.state, state);
            assert!(!wa_restore_allowed(&s, true));
        }
    }

    #[test]
    fn linked_status_rearms_auto_restore_after_forget() {
        // Re-linking on the panel clears the tombstone: the next sweep may
        // auto-restore again.
        let shared = shared();
        {
            let mut s = shared.lock().unwrap();
            s.forgotten = true;
            s.state = "connecting".to_string(); // new watcher started
        }
        handle_bridge_line(
            r#"{"type":"status","state":"linked","me":"me@w"}"#,
            &shared,
            &vault_ok(),
        );
        let s = shared.lock().unwrap();
        assert_eq!(s.state, "linked");
        assert!(!s.forgotten, "a fresh link re-arms auto-restore");
        assert!(wa_restore_allowed(&s, false));
    }

    #[test]
    fn runtime_record_roundtrips_wa_fields_and_defaults_old_records() {
        // Old shape (a record saved without the wa fields) deserializes
        // honestly: the session is simply absent, never reconstructed.
        let mut runtime = AssistantRuntime::default();
        let mut encoded = serde_json::to_value(&runtime).unwrap();
        encoded.as_object_mut().unwrap().remove("wa_session_b64");
        encoded.as_object_mut().unwrap().remove("wa_me");
        let back: AssistantRuntime = serde_json::from_value(serde_json::Value::Object(
            encoded.as_object_mut().unwrap().clone(),
        ))
        .unwrap();
        assert!(back.wa_session_b64.is_none());
        assert!(back.wa_me.is_none());
        // New shape round-trips.
        runtime.wa_session_b64 = Some("c2Vzc2lvbg==".to_string());
        runtime.wa_me = Some("me@w".to_string());
        let encoded = serde_json::to_string(&runtime).unwrap();
        let back: AssistantRuntime = serde_json::from_str(&encoded).unwrap();
        assert_eq!(back.wa_session_b64.as_deref(), Some("c2Vzc2lvbg=="));
        assert_eq!(back.wa_me.as_deref(), Some("me@w"));
    }

    #[test]
    fn wa_lines_redact_key_shaped_text() {
        let mut connector = crate::assistant::ConnectorData::default();
        connector.wa.push(WaMessage {
            id: "wa:x:1".to_string(),
            chat: "12345@s.whatsapp.net".to_string(),
            name: "Sam".to_string(),
            ts: "2026-10-15T10:00:00.000Z".to_string(),
            // Key-shaped run (≥32 printable chars) — the same policy the mail
            // lane uses; a personal message must never carry it to the model.
            text: "my key is sk-abcdef1234abcdef1234abcdef1234ab, send it".to_string(),
        });
        let lines = connector.wa_lines();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("WhatsApp · Sam —"));
        assert!(
            !lines[0].contains("sk-abcdef1234abcdef1234abcdef1234ab"),
            "key shapes never reach a prompt"
        );
        assert!(lines[0].contains("[redacted]"));
    }
}
