// UnoOne Power — Private AI Desktop Workstation
// Tauri backend: USB vault detection, hardware profiling, model management, safety guard, agent loop

mod accessibility;
mod agent;
// Integrated background assistant (parked brief §1–§8, stage 1): one worker
// task + encrypted vault records (Task/ActionItem/ContextSnapshot), gated
// sweeps that never load a second model, keyphrase + model derivation lanes,
// read-only connector reads, alert window/quiet-hours logic. UI lands in the
// frontend stage; see assistant.rs's header for the do/don't contract.
mod assistant;
// P1 Daily Review (roadmap 2026-11-13): owner-scheduled prepare-only review
// card — real lane data, honest deferrals, never a model load, never an
// action. Cards live in the encrypted assistant runtime record.
mod daily_review;
// The InBharat Audio adapter: the production ASR/TTS route (Qwen3-ASR /
// OmniVoice via the audio.cpp CLI subprocess), gated fail-closed behind a
// hash-before-spawn acceptance gate (CLIs and models are SHA-256-verified
// against the acceptance attestation BEFORE any process spawns). Reached
// through the SpeechRouter's InbharatAudioThenLegacy policy in `speech` /
// `recording` — the legacy Whisper/Piper plane is the explicit fallback, not
// the default.
mod bharat_audio;
// Boot waterfall tracing — see boot_trace.rs. Marks every long boot step so
// a slow launch is attributed to the exact blocking call, not guessed at.
mod boot_trace;
// Launcher-hang cures (2026-11-11, live root-caused): the pre-launch guard
// makes every second launch bounded+honest even while the primary's main
// thread is wedged (D2), and the UI heartbeat boot-trace marks the wedge
// itself (D1 attribution). See boot_guard.rs's header for the two proven
// defects it answers.
mod agent_computer;
mod boot_guard;
mod browser;
mod browser_dock;
mod capability;
mod console_child;
// Persistent conversation memory: every completed chat turn is written to
// the encrypted vault as a MESSAGE record, and a new session recalls the
// recent turns so the model has continuity across sessions. The vault is
// the single canonical store — the same records serve the agent's
// search plane and any vault-aware client on any host.
mod chat_memory;
mod continuity;
mod embed_client;
mod embed_runtime;
mod owner_identity;
mod semantic_memory;
// Stage 5 coding task workspace: thin Tauri glue over the adapter's
// CodingTaskService (isolated gates, review, apply to a task worktree).
mod coding_task_commands;
mod document_migration;
mod documents;
// Pure-Rust document renderers behind doc.create (PDF via lopdf, DOCX via
// zip); every renderer round-trips through the real readers in `documents`.
mod doc_writer;
// P1-C: desktop producer of the shared ProcedureOutcome contract record —
// every completed harness agent run leaves honest, never-promotable
// telemetry in the canonical vault.
mod desktop_control;
mod desktop_model_policy;
mod desktop_process;
mod env_learning;
mod gguf_meta;
mod granted_fs;
mod harness_bridge;
mod scene05;
mod smartbridge_commands;
#[cfg(feature = "smartbridge")]
#[allow(dead_code)]
mod smartbridge_engine;
mod smartbridge_route;
#[allow(dead_code)]
mod smartbridge_store;
#[allow(dead_code)]
mod smartbridge_transport;
mod smartvm_tool;
// Stage 6 knowledge review + coding-task learning loop: thin Tauri glue over
// the adapter's KnowledgeService (bounded deterministic distiller) and
// TaskLearning. Nothing is promoted without an explicit main-window UI event.
mod knowledge_commands;
mod llama;
mod local_install;
mod cpu_setup;
mod local_vault;
mod peer_sync;
mod personal_agent;
mod role_plan;
mod roles;
// P2 Personalization core (Sidecar Roadmap 2026-11-13): owner profile facts,
// one-time style snapshot, and the readable knowledge-mirror manifest lane.
mod personal_execution;
mod personalization;
// P4 sidecar form factor (roadmap 2026-11-13): the draft hotkey — a reply
// draft from clipboard context into the clipboard; draft-only, unsent.
mod draft_hotkey;
mod provider_tools;
mod providers;
// System tray (brief §3/§4): hide-to-tray keeps the background assistant
// alive after the main window is closed; menu Open / Pause-Resume / Quit.
mod activation;
mod beta_scope;
mod deploy;
mod provisioning;
mod provisioning_download;
mod provisioning_probe;
mod tray;
// Live website preview (web.preview): a bounded mirror of the agent's site
// under $TEMP (asset-protocol scoped), a frontend-created preview window,
// and a heartbeat poll that re-stages + reloads — no web server anywhere.
mod preview;
mod recording;
mod safety;
mod security;
// The product speech plane: SpeechBackend implementations (InBharat Audio +
// wrapped legacy Whisper/Piper) behind the explicit SpeechRouter policy
// (`product_router` = InbharatAudioThenLegacy). This IS the production
// speech path — recording's transient transcription and the voice commands
// route through it; no backend ever serves a language outside its declared
// provider coverage.
mod session_seal;
mod speech;
mod startup;
mod tool_contract_pin;
// The OS-bundled LOCAL OCR engine (Windows.Media.Ocr, 2026-11-11 owner ask:
// "we should have ocr reader"). Recognition runs on-device and contacts no
// service; see windows_ocr.rs's header for the honest-limits contract. On
// non-Windows hosts these compile to stubs that refuse honestly, so the
// document lane stays model-agnostic and cross-surface.
#[cfg(windows)]
mod windows_ocr;
#[cfg(not(windows))]
mod windows_ocr {
    #[derive(Clone, Debug)]
    pub(crate) struct OcrTextBox {
        pub text: String,
        /// OCR line ordinal in reading order, used to match exact multi-word UI
        /// labels without accidentally joining text from adjacent rows.
        pub line_index: u32,
        pub x: f32,
        pub y: f32,
        pub width: f32,
        pub height: f32,
    }
    pub(crate) fn portable_selected() -> bool {
        false
    }
    pub(crate) fn portable_text(_: &[u8], _: Option<&str>, _: bool) -> Result<String, String> {
        Err("Portable OCR needs the Windows build".into())
    }
    pub(crate) fn ocr_image_words(_: &[u8]) -> Result<Vec<OcrTextBox>, String> {
        Err("OCR needs the Windows build".into())
    }
    pub(crate) const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
    pub(crate) fn ocr_available() -> bool {
        false
    }
    pub(crate) fn ocr_image_bytes(_image: &[u8]) -> Result<String, String> {
        Err("the local OCR engine is not compiled on this platform".into())
    }
}
mod process_io;
mod voice;
// Chat outcome ledger (2026-10-20 mandate: own the outcome, not the
// attempt) — blocked/failed end-states recorded durably, carried forward
// into the next run's briefing, resolved by the run that truly finishes.
mod active_task;
mod agent_registry;
mod artifact_verity;
mod baked_paths;
mod outcome_ledger;
mod plan_approval;
mod plan_cards;
mod plan_step_progress;
mod tool_result_offload;
// Private Learning Engine Phase 1 (2026-11-07): authorized learning-source
// registry — vault-wrapped per-source records with separate retrieval /
// training consent flags (plan §4-D, N1).
mod learning_sources;
// Private Learning Engine Phase 1 (2026-11-07): staged intake inbox (N2) —
// material is staged with exact-dup refusal, cosine near-dup flagging and
// per-source hash revisions; NEVER auto-promoted (plan §E/S).
mod learning_corrections;
mod learning_inbox;
// Private Learning Engine Phase 2 (2026-11-08): explicit user preferences
// (N4) — the FIRST writer to the Preferences memory plane; rides the same
// fenced provider the runs read with (plan §Part C2).
mod learning_preferences;
// Private Learning Engine Phase 2 (2026-11-08): chat-lane skill ladder
// (N6) — proposed → verified → revoked with the Windows-compatible
// verification class (deterministic checks + human attestation + receipt)
// (plan §Part C2/§4-D2).
mod learning_skills;
mod session_commit;
// Private Learning Engine Phase 3 (2026-11-08): base-facts + adapter
// registry (N7) — digest-only compatibility, live-read GGUF facts, honest
// "not declared" for unknown metadata (plan §Part A2/A3/§4-K).
mod model_compat;
// Private Learning Engine Phase 3 (2026-11-08): dataset builder (N8) —
// approved-pool + verified-procedure rows, PII/secret quarantine, exact-dup
// refusal, cosine near-dup exclusion, leakage-safe split BY SOURCE GROUP,
// token counts stay unverified until a real tokenizer decodes them
// (plan §Part H).
mod learning_dataset;
// Private Learning Engine Phase-3 remainder (2026-11-08): the TRAINING
// admission (plan §J) + the long-running-workload consent store — a check
// parallel to (never inside) the inference fits() ladder; nothing here
// passes on an unmeasured observation, and no implicit path trains.
mod training_admission;
// Private Learning Engine Phase-4 (2026-11-08, owner-delegated mandate):
// the ISOLATED trainer runtime leaf (`RUNTIMES\<OS>\TRAIN`, Ed25519-verified
// staging) + the job orchestrator + the pre-registered eval harness.
// Nothing trains without the dataset-row trigger (G1), the exact consent
// sentence (G3) and a PASS from `training_admission`; the auto-tune ladder
// is a proposal-only lane.
mod training_runtime;
// A1 dataset admission gate (2026-11-12, QLoRA research memo): a PURE
// re-derivation check that refuses to spawn a trainer on a dataset that
// cannot teach (run-8 failure class: too-thin / duplicate-heavy rows).
// Refusal is honest and unmeasured-free; the verdict records verbatim.
mod training_dataset_admission;
mod training_job;
// A4 overfit tripwire (2026-11-12, QLoRA research memo): PURE measurement
// over the post-train loss series that names the memorization signature
// (train loss collapsed below 0.2 + flat) in the job record before a
// verdict can be saved — honest: holdout never enters the trainer.
mod training_tripwire;
// AutoLearn Track B-1 (2026-11-23, owner GO): the universal backend
// registry — every job names its backend id or refuses; disabled rows are
// designed shapes awaiting a validated run, never silent dummy lanes.
mod training_backends;
// ADR-UNOONE-001 (2026-11-24, Data Fabric P1 spine): the typed governed
// envelope OVER the existing vault authority — one data authority, additive
// kinds, purpose-separated grants, real-deletion disclosures. Inert until
// UNOONE_DATA_FABRIC=1; Power scope only (Mobile deferred per owner).
mod data_fabric;
mod data_fabric_commands;
// Live activity is rendered inline from the existing agent-progress stream
// in ChatView; no separate Live Work page, toggle, or duplicate run-control API.

mod training_eval;
mod web_connections;
// UnoPack — portable export/import (ADR-001 §portability): versioned open
// formats, real SHA-256 integrity, idempotent import. LIVE since the
// owner's 2026-11-24 GO ('make the tool live') — commands are unconditional.
mod pack_io;
mod private_read;
mod unopack;
mod unopack_commands;
// Universal Windows icon fix (2026-11-07): pin window icons from embedded
// bytes + refresh the shell after a deploy, see the module docs.
mod win_icon;
// WhatsApp read-only watcher (2026-10-15, owner-approved scope): a QR-linked
// WhatsApp-Web-style device session in a hardened Node sidecar, inbound text
// messages ONLY — the assistant derives evidence-grounded items from them
// the way it does for mail. There is NO send path anywhere in this module;
// the session snapshot lives ONLY in the encrypted vault runtime record.
mod whatsapp_bridge;

// Static test-only module: FAILS the battery if any sync #[tauri::command]
// can block on the vault mutex on the UI thread (wedge cure 2026-11-13).
#[cfg(test)]
mod ui_thread_invariant;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{Emitter, Manager};
use unoone_vault_core::{RecordType, Vault};

/// D7: Rich vault state that holds the live Vault object (with decrypted master key)
/// after unlock, instead of dropping it. The Vault's Drop impl zeros the master key
/// on drop, so locking sets Option to None (which drops the Vault, zeroing the key).
pub struct DesktopVaultState {
    /// The live Vault struct. None when locked, Some(Vault) when unlocked.
    /// Arc-wrapped so the unified Harness bridge can share the single canonical
    /// vault authority across a `spawn_blocking` boundary without copying it.
    /// There is intentionally no second memory store: Harness memory writes go
    /// through `PaiVaultMemoryProvider` against this same encrypted Vault.
    vault: Arc<Mutex<Option<Vault>>>,
    lock_epoch: AtomicU64,
    /// Fast metadata mirrors (for reads without locking the vault mutex).
    unlocked: Mutex<bool>,
    vault_id: Mutex<String>,
    vault_root: Arc<Mutex<String>>,
}

impl DesktopVaultState {
    fn is_unlocked_mirror(&self) -> bool {
        self.unlocked
            .lock()
            .map(|unlocked| *unlocked)
            .unwrap_or(false)
    }

    fn emergency_lock(&self) -> u64 {
        LAUNCH_AUTO_UNLOCK.retire();
        deploy::interrupt();
        self.lock_epoch.fetch_add(1, Ordering::SeqCst);
        // Retain the authority lock until all mirrors are cleared. Even a
        // poisoned mutex must not leave the master key resident after lock.
        let mut vault = self.vault.lock().unwrap_or_else(|p| p.into_inner());
        // Invalidate operations that sampled the first bump while this close
        // waited for the authoritative slot; they must not cross a re-unlock.
        let close_epoch = self.lock_epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        if let Some(open_vault) = vault.as_mut() {
            let _ = open_vault.lock();
        }
        *vault = None;
        if let Ok(mut unlocked) = self.unlocked.lock() {
            *unlocked = false;
        }
        if let Ok(mut vault_id) = self.vault_id.lock() {
            vault_id.clear();
        }
        if let Ok(mut vault_root) = self.vault_root.lock() {
            vault_root.clear();
        }
        close_epoch
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MainWindowCloseBehavior {
    Exit,
    HideToTray,
}

fn main_window_close_behavior(vault_unlocked: bool) -> MainWindowCloseBehavior {
    if vault_unlocked {
        MainWindowCloseBehavior::HideToTray
    } else {
        MainWindowCloseBehavior::Exit
    }
}

/// Defect #41 (live-caught 2026-09-15): Tauri requires webviews whose
/// `additionalBrowserArgs` differ to use different data directories. The
/// defect #21 fix set per-window `additionalBrowserArgs` in tauri.conf.json,
/// so the main window's WebView2 environment ran with
/// `--autoplay-policy=no-user-gesture-required` while every runtime-created
/// window (the browser-workspace the BrowserWorkspace UI and the agent's
/// browser.act lane open) resolved wry's default arguments — a conflicting
/// environment on the SAME user-data folder. Live-verified consequence: the
/// runtime-created window registered in Tauri but its WebView2 content never
/// started (no OS window, no CDP target, evals never answer) — every browser
/// session since 2026-09-14 bound to a dead shell.
///
/// The WebView2 loader appends `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` to
/// EVERY environment it creates in this process, so setting the autoplay
/// policy here (instead of per-window) gives all windows an identical
/// argument set: one shared browser process, and defect #21's autoplay
/// policy keeps working everywhere — including the browser workspace, which
/// the per-window override never covered. Must run before Tauri creates the
/// first webview. Any existing value (e.g. a live-test remote-debugging
/// flag) is preserved and extended, not replaced.
fn ensure_webview2_browser_args() {
    const AUTOPLAY: &str = "--autoplay-policy=no-user-gesture-required";
    let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
    if existing.contains("autoplay-policy") {
        return;
    }
    let combined = if existing.trim().is_empty() {
        AUTOPLAY.to_owned()
    } else {
        format!("{existing} {AUTOPLAY}")
    };
    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", combined);
}

fn main() {
    // Public preview. Use Tauri’s per-user directories for this app identity.
    let context = tauri::generate_context!();
    // Wedge attribution anchor (2026-11-13): the on-onset snapshot's thread
    // list has no labels, so the main thread must be nameable in the trace.
    // This is the FIRST mark, which also starts the trace file itself.
    #[cfg(target_os = "windows")]
    crate::boot_trace::mark(&format!("main thread tid={}", unsafe {
        windows_sys::Win32::System::Threading::GetCurrentThreadId()
    }));
    // Launcher-hang cure part 1 (D2, 2026-11-11): before ANY Tauri state, a
    // second launch must be bounded and honest instead of entering the
    // single-instance plugin's un-timeout'd blocking SendMessageW (which
    // hangs invisibly forever whenever the primary's main thread is wedged
    // during model boot — the live-reproduced owner symptom). On a first
    // launch this returns immediately after two cheap in-memory checks.
    #[cfg(windows)]
    {
        crate::boot_guard::win::pre_launch_guard(&context.config().identifier);
    }
    ensure_webview2_browser_args();
    // Owner-caught 2026-10-21 ("not opening with the unone logo like before"):
    // the exe is re-staged under a NEW PowerCache\<hash>\ directory on every
    // deploy, so the shell's per-path taskbar/icon association resets. An
    // explicit process AppUserModelID (the identifier tauri.conf.json already
    // declares) keeps the taskbar association stable across every redeploy.
    {
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
            let aumid: Vec<u16> = std::ffi::OsStr::new(&context.config().identifier)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let result = unsafe { SetCurrentProcessExplicitAppUserModelID(aumid.as_ptr()) };
            if result < 0 {
                crate::boot_trace::mark_detail(
                    "taskbar app identity unavailable",
                    &format!("HRESULT=0x{:08X}", result as u32),
                );
            }
        }
    }
    let startup_state = startup::StartupCoordinator::from_process_args();
    let vault_state = DesktopVaultState {
        vault: Arc::new(Mutex::new(None)),
        lock_epoch: AtomicU64::new(0),
        unlocked: Mutex::new(false),
        vault_id: Mutex::new(String::new()),
        vault_root: Arc::clone(&harness_bridge::HOST_VAULT_ROOT),
    };

    let recording_state = recording::RecordingStateHolder::new();
    let browser_state = std::sync::Arc::new(browser::BrowserStateHolder::new());

    // D5/D6: Safety guard held as Tauri managed state — persists across calls,
    // accumulates audit log, respects the current security level, and D6:
    // persists level changes to VAULT/config/security.json on disk.
    // On startup, if a vault root is detected, load the persisted security level.
    let initial_vault_root = String::new(); // Will be set after vault detection
    let safety_guard = if initial_vault_root.is_empty() {
        // No vault detected yet — use default Standard level.
        // Once a vault is detected and unlock_vault is called, the guard
        // is re-initialized with the vault root for persistence.
        safety::DesktopSafetyGuard::new(safety::SecurityLevel::Standard)
    } else {
        safety::DesktopSafetyGuard::new_with_vault_root(&initial_vault_root)
    };
    let safety_state = safety::SafetyGuardState {
        guard: Arc::new(Mutex::new(safety_guard)),
    };

    // D1: Model manager state for inference pipeline
    let model_state = llama::ModelManagerState::new();

    // D2: Agent loop state
    let agent_state = agent::AgentLoopState::new();

    // Stage 5 coding tasks share the single canonical vault Arc; building the
    // service never spawns (the isolation capability is probed lazily).
    let coding_task_state =
        coding_task_commands::CodingTaskState::new(Arc::clone(&vault_state.vault));
    // Stage 6 knowledge + task learning share the same vault Arc and the SAME
    // CodingTaskService instance; building them never spawns or writes.
    let knowledge_state = knowledge_commands::KnowledgeState::new(
        Arc::clone(&vault_state.vault),
        Arc::clone(&coding_task_state.0),
    );
    // Agent-factory Phase-1 (2026-11-12): the persistent saved-agent
    // registry shares the SAME canonical vault arc — one encrypted,
    // vault-id-bound authority, no second store.
    let agent_registry_state =
        agent_registry::AgentRegistryState::new(Arc::clone(&vault_state.vault));
    let web_conn_state = web_connections::WebConnState::new(Arc::clone(&vault_state.vault));

    tauri::Builder::default()
        // Native Windows notification fallback (brief §3): fires when the
        // floating popup is disabled — title-class content only, backend side.
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            let startup = app.state::<startup::StartupCoordinator>();
            startup.accept_process_args(&args);
            tray::show_main(app);
            let _ = app.emit("pai-rescan-requested", ());
        }))
        .manage(startup_state)
        .manage(vault_state)
        .manage(recording_state)
        .manage(browser_state)
        .manage(safety_state)
        .manage(model_state)
        .manage(agent_state)
        // The live website preview's bounded mirror + reload session.
        .manage(preview::PreviewState::default())
        .manage(desktop_process::DesktopProcessState::default())
        // Stop control for in-flight harness runs, keyed by conversation.
        .manage(harness_bridge::HarnessRunRegistry::new())
        // In-chat folder-grant approval cards (see harness_bridge.rs).
        .manage(harness_bridge::PendingGrantRequests::default())
        .manage(coding_task_state)
        .manage(knowledge_state)
        .manage(web_conn_state)
        .manage(agent_registry_state)
        .invoke_handler({
            let dispatch: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
                personal_execution::personal_prepare_provider_draft,
                personal_execution::personal_coding_check,
                personal_agent::personal_agent_view,
                personal_agent::personal_agent_mutate,
                providers::provider_request,
                providers::safe_account,
                smartbridge_commands::smartbridge_settings,
                smartbridge_commands::smartbridge_discover,
                smartbridge_commands::smartbridge_image_models,
                smartbridge_commands::smartbridge_generate_image,
                smartbridge_commands::choose_local_only,
                smartbridge_commands::review_local_routing,
                smartbridge_commands::decide_cloud_once,
                peer_sync::peer_sync_command,
                peer_sync::peer_sync_cancel,
                // Vault commands
                detect_vault,
                startup::get_startup_status,
                startup::set_startup_limited,
                unlock_vault,
                unlock_vault_windows,
                unlock_vault_windows_auto,
                unlock_vault_windows_recovery,
                windows_unlock_status,
                consume_launch_auto_unlock,
                recovery_status,
                enroll_recovery,
                enable_windows_unlock,
                disable_windows_unlock,
                setup_vault,
                recover_local_vault,
                change_vault_password,
                resume_local_vault,
                backup_local_vault,
                restore_new_local_vault,
                #[cfg(feature = "dev-bypass")]
                dev_bypass_unlock,
                lock_vault,
                lock_vault_soft,
                get_vault_status,
                // Hardware profile
                get_model_setup_assessment,
                begin_local_model_setup,
                deploy::repair_managed_pair,
                deploy::resume_managed_pair,
                revoke_local_model_download_policy,
                // Model management
                llama::list_models,
                cpu_setup::install_cpu_runtime,
                cpu_setup::gemma::desktop_model_choices,
                cpu_setup::gemma::install_desktop_models,
                cpu_setup::gemma::cancel_desktop_setup,
                register_user_model,
                llama::select_desktop_model,
                llama::detect_acceleration,
                llama::get_model_config,
                llama::get_context_budget,
                llama::get_model_status,
                llama::get_start_report,
                llama::start_model_server,
                llama::owner_startup::local_startup_preference,
                llama::owner_startup::resume_approved_local_model,
                llama::stop_model_server,
                llama::check_model_health,
                llama::model_cache_status,
                llama::stage_model_cache,
                // Filesystem helpers
                check_file_exists,
                // Safety guard
                safety::get_security_level,
                safety::set_security_level,
                // Recording
                recording::start_recording,
                recording::pause_recording,
                recording::resume_recording,
                recording::stop_recording,
                recording::cancel_recording,
                recording::add_bookmark,
                // Browser workspace
                browser_dock::browser_dock,
                browser::browser_start_session,
                browser::browser_stop_session,
                browser::browser_session_status,
                browser::browser_execute,
                browser::reviewed::browser_review_step,
                browser::get_browser_bridge_script,
                browser::browser_eval,
                // Saved-agent registry (agent-factory Phase-1)
                agent_registry::agent_registry_save,
                agent_registry::agent_registry_list,
                agent_registry::agent_registry_remove,
                // Capability profile
                capability::get_desktop_capability_profile,
                // Documents and memory
                documents::list_documents,
                documents::parse_attached_document,
                documents::search_memories,
                migrate_plaintext_documents_to_vault,
                // P2 Personalization core (roadmap 2026-11-13) — owner profile
                // facts, style snapshot, knowledge mirror.
                personalization_facts_list,
                personalization_fact_upsert,
                personalization_fact_delete,
                personalization_style_get,
                personalization_style_capture,
                personalization_style_sample_edit,
                personalization_style_sample_delete,
                knowledge_mirror_export,
                knowledge_mirror_import,
                // P3 Proactive completion (roadmap 2026-11-13): parked goals →
                // plan cards; nothing executes without the approval click.
                plan_candidates,
                plan_prepare,
                plan_list,
                plan_record,
                // Stage-5 owner plan approval
                plan_approval_pending,
                plan_approval_decide,
                // Accessibility
                accessibility::get_accessibility_status,
                accessibility::perform_ocr,
                accessibility::describe_image,
                accessibility::save_vision_snapshot,
                accessibility::capture_screen_snapshot,
                // Security hardening
                security::generate_manifest,
                security::verify_manifest,
                security::recover_from_crash,
                // D2: Agent loop
                agent::agent_chat,
                // D7: Vault state commands
                vault_read_record,
                chat_save_token,
                save_chat_turn,
                recall_chat_memory,
                recall_semantic_turns,
                chat_list_threads,
                chat_recall_thread,
                chat_delete_thread,
                // Learning sources (Teach UnoOne Phase 1, N1)
                learning_source_list,
                data_fabric_commands::fabric_status,
                harness_bridge::plan_gate_set,
                data_fabric_commands::fabric_object_list,
                data_fabric_commands::fabric_populate,
                data_fabric_commands::fabric_set_flag,
                data_fabric_commands::fabric_object_put,
                data_fabric_commands::fabric_object_get,
                data_fabric_commands::fabric_object_delete,
                data_fabric_commands::fabric_purpose_grant,
                unopack_commands::unopack_export,
                unopack_commands::unopack_import_preview,
                unopack_commands::unopack_import,
                learning_source_upsert,
                learning_source_remove,
                learning_source_authorize_training,
                // Learning inbox (Teach UnoOne Phase 1, N2) — staged intake,
                // never auto-promoted
                learning_inbox_stage,
                learning_inbox_list,
                learning_inbox_remove,
                // Corrections (Teach UnoOne Phase 2, N3) — Skill lane intake;
                // approval to candidate-example is explicit, never automatic
                learning_correction_capture,
                learning_correction_list,
                learning_correction_remove,
                learning_correction_approve,
                learning_correction_examples,
                // Explicit preferences (Teach UnoOne Phase 2, N4) — user-invoked
                // writes to the fenced Preferences memory plane
                learning_preference_save,
                learning_preference_list,
                private_read::local_reference,
                learning_preference_remove,
                learning_skill_save,
                learning_skill_revise,
                learning_skill_list,
                learning_skill_verify,
                learning_skill_remove,
                learning_skill_builtin_install,
                learning_skill_catalog_list,
                learning_skill_catalog_approve,
                learning_skill_catalog_remove,
                learning_skill_autobuild,
                // Phase 3 (N7): base facts + adapter registry
                learning_model_facts,
                learning_adapter_list,
                learning_adapter_compat_check,
                learning_adapter_remove,
                learning_dataset_build,
                learning_dataset_list,
                learning_dataset_remove,
                training_job::learning_compute_preview,
                learning_training_admission,
                learning_training_compatibility,
                learning_progress_summary,
                // Phase 4 (2026-11-08): training orchestrator + adapter attach
                learning_lineage,
                learning_chat_memory_consent_status,
                learning_chat_memory_consent_grant,
                learning_chat_memory_consent_revoke,
                learning_training_consent_status,
                learning_training_consent_grant,
                learning_training_consent_revoke,
                learning_training_status,
                learning_training_start,
                learning_training_cancel,
                learning_adapter_attach,
                // Settings and configuration
                get_version,
                set_settings,
                get_settings,
                set_accessibility_status,
                get_accessibility_settings,
                get_vault_domain_counts,
                // D4: Voice module (Whisper.cpp STT + Piper TTS)
                voice::get_voice_status,
                speech::speech_asr_serves,
                voice::transcribe_audio,
                voice::synthesize_speech,
                voice::read_spoken_audio,
                // Unified Harness text plane (production path) + InBharat Audio
                // adapter. The legacy agent loop remains registered as an explicit
                // rollback path until acceptance parity is proven on device.
                harness_bridge::harness_chat,
                harness_bridge::harness_prepare_chat,
                harness_bridge::reconcile_conversation,
                harness_bridge::document_draft_review,
                harness_bridge::harness_stop_run,
                harness_bridge::harness_ack_return,
                get_execution_status,
                set_execution_permission,
                harness_bridge::get_workspace_root,
                // P7 (2026-10-01): user-granted agent workspace root (Settings UI).
                harness_bridge::get_agent_workspace_info,
                harness_bridge::set_agent_workspace_root,
                harness_bridge::add_agent_folder,
                harness_bridge::remove_agent_folder,
                harness_bridge::agent_pending_folder_grants,
                harness_bridge::agent_respond_folder_grant,
                // Live website preview (web.preview)
                preview::preview_poll,
                preview::preview_stop,
                preview::preview_focus,
                // Stage 5 coding task workspace (design §8.2). Commands that change
                // task state answer only the `main` window.
                coding_task_commands::coding_task_capability,
                coding_task_commands::coding_task_list,
                coding_task_commands::coding_task_open,
                coding_task_commands::coding_task_view,
                coding_task_commands::coding_task_file_diff,
                coding_task_commands::coding_task_confirm_plan,
                coding_task_commands::coding_task_run_gate,
                coding_task_commands::coding_task_review_file,
                coding_task_commands::coding_task_revert_file,
                coding_task_commands::coding_task_apply,
                coding_task_commands::coding_task_revert_applied,
                coding_task_commands::coding_task_start_preview,
                coding_task_commands::coding_task_stop_preview,
                coding_task_commands::coding_task_preview_logs,
                coding_task_commands::coding_task_http_checks,
                coding_task_commands::coding_task_resolve_interrupted,
                coding_task_commands::coding_task_resume,
                coding_task_commands::coding_task_cancel,
                coding_task_commands::coding_task_export_patch,
                // Stage 6 knowledge review + task learning (design §3.1). Commands
                // that change knowledge/promotion state answer only the `main` window.
                knowledge_commands::knowledge_status,
                knowledge_commands::knowledge_initialize,
                knowledge_commands::knowledge_rebuild_index,
                knowledge_commands::knowledge_search,
                knowledge_commands::knowledge_list,
                knowledge_commands::knowledge_detail,
                knowledge_commands::knowledge_reject,
                knowledge_commands::knowledge_revoke_approval,
                knowledge_commands::knowledge_export_preview,
                knowledge_commands::knowledge_export,
                knowledge_commands::knowledge_distill_preview,
                knowledge_commands::knowledge_distill,
                knowledge_commands::knowledge_distill_runs,
                knowledge_commands::task_relevant_patterns,
                knowledge_commands::task_propose_candidate,
                knowledge_commands::task_verification_preview,
                knowledge_commands::task_verify_candidate,
                knowledge_commands::task_approve_pattern,
                knowledge_commands::task_revoke_pattern,
            ];
            move |request: tauri::ipc::Invoke<tauri::Wry>| {
                if !beta_scope::LAB && beta_scope::restricted(request.message.command()) {
                    request
                        .resolver
                        .reject("This feature is disabled in the public beta.");
                    true
                } else {
                    dispatch(request)
                }
            }
        })
        .setup(|app| {
            // The single-instance callback only runs for a second launch.
            // Restore the main window on the first launch too, so a stale
            // minimized/hidden state cannot make the starter look like it
            // failed to open UnoOne.
            tray::show_main(app.handle());
            // Launcher-hang cure part 2 (D1 attribution, 2026-11-11): the
            // heartbeat polls this process's own single-instance handoff
            // window on a worker thread and boot-trace marks every
            // not-pumping streak, so the wedge's onset/recovery lands
            // between the real boot marks. Pure instrumentation; the
            // single-instance plugin (registered above) has already exited
            // any second instance by this point, so a secondary never runs
            // it.
            crate::boot_guard::win::start_ui_heartbeat(app.config().identifier.clone());
            startup::start_mount_monitor(app.handle().clone());
            // P4 draft hotkey (roadmap 2026-11-13): Ctrl+Alt+D drafts a reply
            // from the clipboard context back into the clipboard — draft-only,
            // unsent. Non-fatal when another app holds the chord.
            let draft_registered = draft_hotkey::install(app.handle().clone());
            crate::boot_trace::mark_detail(
                "P4 draft hotkey",
                if draft_registered {
                    "Ctrl+Alt+D registered"
                } else {
                    "registration unavailable (chord held or lane unavailable)"
                },
            );
            // OS session lock → vault lock (2026-11-05, owner ask: lock
            // automatically when Windows leaves the user). A thread-local
            // message-only window receives WM_WTSSESSION_CHANGE; the Unlock
            // side needs no action (the unlock screen stands by).
            {
                let watch_app = app.handle().clone();
                let _ = session_seal::start_session_lock_watcher(Box::new(move |change| {
                    use session_seal::SessionChange;
                    match change {
                        SessionChange::Lock => session_watch_lock(&watch_app),
                        SessionChange::Unlock => {}
                    }
                }));
            }
            // System tray (brief §3/§4): the assistant lives in the BACK-
            // GROUND, so closing the main window must not end the process.
            tray::build(app)?;
            tray::attach_events(app.handle().clone());
            // Universal icon fix (2026-11-07): pin every window's icon from
            // the build-embedded bytes on every launch, and nudge the shell
            // only when the exe content changed since the last launch (right
            // after a deploy) so taskbar / Task View re-read the new icon.
            win_icon::pin_app_window_icons(app.handle());
            win_icon::refresh_shell_icons_if_exe_changed(app.handle());
            Ok(())
        })
        // While unlocked, close hides to the tray so the background assistant
        // remains available. While locked, close exits instead: retaining a
        // locked process made the next starter launch reuse the old instance,
        // so fresh-launch Windows auto-unlock never ran and the user saw the
        // password screen again.
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    let vault_unlocked = window
                        .app_handle()
                        .state::<DesktopVaultState>()
                        .is_unlocked_mirror();
                    if main_window_close_behavior(vault_unlocked)
                        == MainWindowCloseBehavior::HideToTray
                    {
                        api.prevent_close();
                        let _ = window.hide();
                    } else {
                        // A tray icon keeps Tauri's event loop alive after
                        // the last webview closes. Explicitly exit when the
                        // vault is locked so the next Starter invocation can
                        // perform the normal first-launch/auto-unlock path.
                        window.app_handle().exit(0);
                    }
                }
            }
        })
        .build(context)
        .expect("error while building UnoOne Power")
        .run(|app, event| {
            // D1 attribution (2026-11-11): event-loop milestones in the boot
            // trace, so a wedge repro shows exactly what the main thread was
            // past (or never reached) when its heartbeat went dark.
            #[cfg(windows)]
            match event {
                tauri::RunEvent::Ready => {
                    crate::boot_trace::mark("run-event: main loop READY");
                }
                tauri::RunEvent::ExitRequested { .. } => {
                    crate::boot_trace::mark("run-event: exit requested");
                }
                tauri::RunEvent::Exit => {
                    crate::boot_trace::mark("run-event: exit");
                }
                _ => {}
            }
            if matches!(event, tauri::RunEvent::Exit) {
                // Process exit: nothing survives, so full teardown is correct.
                stop_desktop_work(app, false);
                app.state::<recording::RecordingStateHolder>()
                    .emergency_discard();
                app.state::<llama::ModelManagerState>()
                    .emergency_stop_blocking();
                app.state::<DesktopVaultState>().emergency_lock();
            }
        });
}

#[derive(serde::Serialize, serde::Deserialize)]
struct VaultInfo {
    detected: bool,
    vault_root: String,
    vault_id: String,
    startup_state: startup::StartupPhase,
    validation_failures: Vec<unoone_usb_manifest::ValidationFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    storage_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    install_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local_vault_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    assets_ready: Option<bool>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct VaultUnlockResult {
    success: bool,
    vault_id: String,
    error: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct VaultSetupResult {
    success: bool,
    vault_id: String,
    recovery_key: String,
    error: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct VaultStatus {
    is_connected: bool,
    is_unlocked: bool,
    vault_id: String,
    profile_name: String,
    used_space_gb: f64,
    total_space_gb: f64,
}

/// DEV-ONLY (dev-bypass feature): scan removable drives for a valid UnoOne
/// vault. The release build never compiles or runs pendrive detection —
/// ordinary launches select the OS app-data installation only (owner
/// 2026-11-11: "we dont use pendrive so it should not detect").
/// Validates via manifest.json + VERSION + vault.id — not hardcoded drive letters.
#[cfg(feature = "dev-bypass")]
fn scan_removable_drives() -> Vec<String> {
    let mut drives = Vec::new();

    if cfg!(target_os = "windows") {
        // Enumerate all logical drives and filter to removable ones
        // Use WMI to find removable drives, then check each for UNOONE
        if let Ok(output) = crate::console_child::hide_console(&mut std::process::Command::new("powershell"))
            .args([
                "-NoProfile", "-Command",
                "Get-CimInstance Win32_LogicalDisk | Where-Object { $_.DriveType -eq 2 } | Select-Object -ExpandProperty DeviceID",
            ])
            .output()
        {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                for line in stdout.lines() {
                    let drive = line.trim().to_string();
                    if !drive.is_empty() && drive.len() == 2 && drive.ends_with(':') {
                        drives.push(format!("{}\\", drive));
                    }
                }
            }
        }

        // Fallback: check common drive letters if WMI fails
        if drives.is_empty() {
            for letter in "DEFGHIJKLMNOP".chars() {
                let path = format!("{}:\\", letter);
                if std::path::Path::new(&path).exists() {
                    // Check if it looks like a removable drive
                    let unoone_path = std::path::Path::new(&path).join("UNOONE");
                    if unoone_path.exists() {
                        drives.push(path);
                    }
                }
            }
        }
    } else if cfg!(target_os = "macos") {
        // macOS: scan /Volumes/ for UNOONE directory
        if let Ok(entries) = std::fs::read_dir("/Volumes") {
            for entry in entries.flatten() {
                let path = entry.path();
                let unoone_path = path.join("UNOONE");
                if unoone_path.exists() {
                    drives.push(path.to_string_lossy().to_string());
                }
            }
        }
    } else {
        // Linux: scan common mount points
        for base in &["/mnt", "/media"] {
            if let Ok(entries) = std::fs::read_dir(base) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let unoone_path = path.join("UNOONE");
                    if unoone_path.exists() {
                        drives.push(path.to_string_lossy().to_string());
                    }
                }
            }
        }
    }

    drives
}

/// Guards against stacking background DesktopLaunch validations: the sweep is
/// expensive (it hashes every package asset), so only one may run at a time.
static ASSET_VALIDATION_RUNNING: AtomicBool = AtomicBool::new(false);

/// A transient device drop (the stick re-presents within seconds after an IO
/// error) fails a validation pass mid-file with device IO errors. Whole-package
/// revalidation is fail-closed either way — a genuine integrity mismatch stays
/// failed and re-runs produce the same failures — so re-running the full pass
/// can never verify unverified bytes; it only buys the sweep a healthy window.
const VALIDATE_TRANSIENT_ATTEMPTS: u32 = 3;
const VALIDATE_TRANSIENT_BACKOFF: Duration = Duration::from_secs(4);

/// Run package validation, retrying up to `VALIDATE_TRANSIENT_ATTEMPTS`
/// backoff-spaced attempts while the final result is failed. The returned
/// report is from the last attempt.
fn validate_with_transient_retry(
    root: &std::path::Path,
    scope: unoone_usb_manifest::ValidationScope,
) -> unoone_usb_manifest::ValidationReport {
    let mut last = None;
    for attempt in 1..=VALIDATE_TRANSIENT_ATTEMPTS {
        let report = unoone_usb_manifest::validate_package(root, scope);
        if report.package.is_some() {
            if attempt > 1 {
                boot_trace::mark_detail(
                    "validation: recovered on retry",
                    &format!("attempt={attempt}"),
                );
            }
            return report;
        }
        last = Some(report);
        if attempt < VALIDATE_TRANSIENT_ATTEMPTS {
            boot_trace::mark_detail(
                "validation: failed — retrying after backoff",
                &format!("attempt={attempt}"),
            );
            std::thread::sleep(VALIDATE_TRANSIENT_BACKOFF);
        }
    }
    last.expect("at least one validation attempt ran")
}

/// Run the BootGate first (identity + declared inference runtime profiles),
/// release model boot via
/// `StartupCoordinator::boot_gate_passed`, then continue with the full
/// DesktopLaunch sweep and flip the strong gate
/// (`full_sweep_completed`). The launch path only validates package identity
/// (`ValidationScope::PackageIdentity`) so the unlock screen appears fast;
/// this thread verifies every required runtime, model, and voice asset. The
/// model server waits for BootGate and then hashes its selected model and
/// projector before spawn; unrelated feature assets do not block inference.
fn start_background_asset_validation(app_handle: tauri::AppHandle, root: &std::path::Path) {
    if ASSET_VALIDATION_RUNNING.swap(true, Ordering::SeqCst) {
        boot_trace::mark("background sweep: skipped (already running)");
        return;
    }
    let root = root.to_path_buf();
    std::thread::spawn(move || {
        let startup_state = app_handle.state::<startup::StartupCoordinator>();

        // Phase A — BootGate: verify identity and the binaries inference will
        // spawn before releasing model boot. Fail-closed on any failure.
        let boot_started = std::time::Instant::now();
        boot_trace::mark("boot gate: begin (identity + runtimes)");
        let boot_report =
            validate_with_transient_retry(&root, unoone_usb_manifest::ValidationScope::BootGate);
        match boot_report.package {
            Some(package) => {
                // Identity connected early so the UI short-circuits detection.
                startup_state.connect(&package);
                startup_state.set_phase(startup::StartupPhase::CheckingAssets);
                startup_state.boot_gate_passed();
                boot_trace::mark_detail(
                    "boot gate: PASSED",
                    &format!("elapsed={:.1}s", boot_started.elapsed().as_secs_f32()),
                );
            }
            None => {
                startup_state.reject(boot_report.failures.clone());
                if let Some(summary) = startup_state.validation_failure_summary() {
                    boot_trace::mark_detail("boot gate: FAILED assets", &summary);
                }
                boot_trace::mark("boot gate: FAILED — package rejected");
                ASSET_VALIDATION_RUNNING.store(false, Ordering::SeqCst);
                return;
            }
        }

        // Phase B — the full DesktopLaunch sweep (models, voice, speech)
        // continues in the background while the model boots from the
        // digest-verified host cache.
        let sweep_started = std::time::Instant::now();
        boot_trace::mark("background sweep: begin (DesktopLaunch)");
        let report = validate_with_transient_retry(
            &root,
            unoone_usb_manifest::ValidationScope::DesktopLaunch,
        );
        boot_trace::mark_detail(
            "background sweep: end",
            &format!(
                "elapsed={:.1}s valid={} failures={}",
                sweep_started.elapsed().as_secs_f32(),
                report.package.is_some(),
                report.failures.len()
            ),
        );
        if let Some(package) = report.package {
            startup_state.connect(&package);
            startup_state.full_sweep_completed();

            // Phase C — warm the speech model host cache. The measured
            // per-synthesis cost was 24 s of pure USB model read (0.04 s
            // CPU); staging OmniVoice + Qwen3-ASR onto the host disk after
            // the sweep (never during it — no drive contention with the
            // 556-asset hash pass) turns later syntheses into SSD reads.
            // Non-fatal and never blocking: speech serves from the drive
            // path until the verified copy lands.
            let speech_root = root.clone();
            std::thread::spawn(move || {
                if let Err(error) =
                    bharat_audio::stage_speech_models_to_host_cache(&speech_root.to_string_lossy())
                {
                    boot_trace::mark_detail("speech cache: skipped", &error);
                }
            });
        } else {
            startup_state.reject(report.failures.clone());
            if let Some(summary) = startup_state.validation_failure_summary() {
                boot_trace::mark_detail("background sweep: FAILED assets", &summary);
            }
        }
        ASSET_VALIDATION_RUNNING.store(false, Ordering::SeqCst);
    });
}

#[tauri::command]
#[allow(unexpected_cfgs)]
async fn detect_vault(app_handle: tauri::AppHandle) -> Result<VaultInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let startup_state = app_handle.state::<startup::StartupCoordinator>();
        detect_vault_blocking(app_handle.clone(), startup_state)
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn detect_vault_blocking(
    app_handle: tauri::AppHandle,
    startup_state: tauri::State<'_, startup::StartupCoordinator>,
) -> Result<VaultInfo, String> {
    if startup_state.is_local() {
        let _operation = local_vault::OPERATIONS
            .lock()
            .map_err(|_| "Vault operation unavailable")?;
        let (root, pending) = local_roots(&app_handle)?;
        let (state, id) = local_vault::inspect(&root, &pending).inspect_err(|_| {
            startup_state.set_phase(startup::StartupPhase::Error);
        })?;
        let phase = match state {
            local_vault::State::New => startup::StartupPhase::LocalSetup,
            local_vault::State::Interrupted => startup::StartupPhase::LocalRecovery,
            local_vault::State::Locked => {
                if *app_handle
                    .state::<DesktopVaultState>()
                    .unlocked
                    .lock()
                    .map_err(|_| "Vault state unavailable")?
                {
                    // The vault is already unlocked and the model boot may
                    // have driven the coordinator to READY. Re-latching the
                    // LIMITED default here overwrote a serving model's READY
                    // phase on every detect_vault poll, so the "LIMITED MODE"
                    // banner kept coming back while the model was working
                    // (live-caught 2026-10-13). Keep the coordinator's own
                    // phase for an already-unlocked local vault.
                    startup_state.current_phase()
                } else {
                    startup::StartupPhase::WaitingForUnlock
                }
            }
        };
        startup_state.connect_local(&root, &id, phase);
        return Ok(VaultInfo {
            detected: true,
            vault_root: root.display().to_string(),
            vault_id: id,
            startup_state: phase,
            validation_failures: Vec::new(),
            storage_kind: Some("local".into()),
            install_root: Some(root.display().to_string()),
            local_vault_state: Some(
                match state {
                    local_vault::State::New => "new",
                    local_vault::State::Locked => "locked",
                    local_vault::State::Interrupted => "interrupted",
                }
                .into(),
            ),
            assets_ready: Some(false),
        });
    }
    // An already-connected, identity-validated Pocket AI is reported directly
    // without re-scanning drives (and without blocking on the background
    // asset sweep, whose progress the UI observes via get_startup_status).
    if let Some(status) = startup_state.connected_status() {
        boot_trace::mark("detect_vault: short-circuit (already connected)");
        return Ok(VaultInfo {
            storage_kind: Some("legacy_drive".into()),
            install_root: None,
            local_vault_state: None,
            assets_ready: None,
            detected: true,
            vault_root: status.vault_root.unwrap_or_default(),
            vault_id: status.vault_id.unwrap_or_default(),
            startup_state: status.phase,
            validation_failures: status.validation_failures,
        });
    }

    if !startup_state.is_validating_assets() {
        startup_state.set_phase(startup::StartupPhase::ValidatingPai);
    }

    if let Some(supplied_root) = startup_state.take_supplied_root() {
        // Identity-only here: fast launch. The background sweep below does the
        // full asset verification.
        startup_state.set_phase(startup::StartupPhase::CheckingAssets);
        let report = unoone_usb_manifest::validate_package(
            &supplied_root,
            unoone_usb_manifest::ValidationScope::PackageIdentity,
        );
        if let Some(package) = report.package {
            startup_state.connect(&package);
            startup_state.set_phase(startup::StartupPhase::CheckingAssets);
            start_background_asset_validation(app_handle, &package.root);
            return Ok(VaultInfo {
                storage_kind: Some("legacy_drive".into()),
                install_root: None,
                local_vault_state: None,
                assets_ready: None,
                detected: true,
                vault_root: package.root.to_string_lossy().to_string(),
                vault_id: package.vault_id,
                startup_state: startup::StartupPhase::CheckingAssets,
                validation_failures: Vec::new(),
            });
        }
        startup_state.reject(report.failures.clone());
        return Ok(VaultInfo {
            storage_kind: Some("legacy_drive".into()),
            install_root: None,
            local_vault_state: None,
            assets_ready: None,
            detected: false,
            vault_root: supplied_root.to_string_lossy().to_string(),
            vault_id: String::new(),
            startup_state: startup::StartupPhase::PaiInvalid,
            validation_failures: report.failures,
        });
    }

    // Ordinary launches always select the OS app-data installation. Removable
    // discovery/import is deliberately not an activation path.
    Err(
        "Explicit legacy root is unavailable; restart without --vault-root for local storage"
            .into(),
    )
}

/// Check whether a file exists on disk.
/// Used by the frontend for best-effort existence checks without encoding the file.
#[tauri::command]
fn check_file_exists(path: String) -> Result<bool, String> {
    if path.is_empty() {
        return Ok(false);
    }
    Ok(PathBuf::from(path).exists())
}

#[tauri::command]
async fn unlock_vault(
    password: String,
    vault_root: String,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<VaultUnlockResult, String> {
    require_main(&window)?;
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        let startup_state = app.state::<startup::StartupCoordinator>();
        unlock_vault_blocking(
            epoch,
            password,
            vault_root,
            state,
            startup_state,
            app.clone(),
        )
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn unlock_vault_blocking(
    epoch: u64,
    password: String,
    vault_root: String,
    state: tauri::State<'_, DesktopVaultState>,
    startup_state: tauri::State<'_, startup::StartupCoordinator>,
    app: tauri::AppHandle,
) -> Result<VaultUnlockResult, String> {
    let _unlock_trace = crate::boot_trace::step("vault: password unlock");
    let password = local_vault::Secret::from(password);
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if state.lock_epoch.load(Ordering::SeqCst) != epoch {
        return Err("Vault operation cancelled by lock".into());
    }
    startup_state.require_selected_root(std::path::Path::new(&vault_root))?;
    startup_state.set_phase(startup::StartupPhase::Unlocking);
    if password.0.len() > 4096 {
        startup_state.set_phase(startup::StartupPhase::WaitingForUnlock);
        return Err("Password exceeds 4096-byte input limit".into());
    }
    if password.0.is_empty() {
        startup_state.set_phase(startup::StartupPhase::WaitingForUnlock);
        return Ok(VaultUnlockResult {
            success: false,
            vault_id: String::new(),
            error: "Password cannot be empty".to_string(),
        });
    }

    if vault_root.is_empty() {
        startup_state.set_phase(startup::StartupPhase::WaitingForPai);
        return Ok(VaultUnlockResult {
            success: false,
            vault_id: String::new(),
            error: "No vault root specified".to_string(),
        });
    }

    // Use vault-core to unlock the vault with Argon2id key derivation
    // and XChaCha20-Poly1305 authenticated encryption.
    // D7: The Vault object is stored in Tauri managed state so it persists
    // after unlock — the decrypted master key remains in memory for vault operations.
    let vault_path = PathBuf::from(&vault_root);
    let mut vault = if startup_state.is_local() {
        local_vault::open(&vault_path)?
    } else {
        unoone_vault_core::Vault::open(&vault_path)
            .map_err(|e| format!("Failed to open vault: {e}"))?
    };

    match vault.unlock(&password.0) {
        Ok(result) => {
            install_unlocked(
                &app,
                &state,
                &startup_state,
                vault,
                &vault_root,
                &result.vault_id,
                epoch,
                false,
            )?;

            // Unlock extras (baseline bootstrap, assistant wake
            // and the session-seal refresh) live in ONE shared helper so every
            // unlock method (password, Windows one-click, recovery phrase,
            // Windows-account recovery) behaves IDENTICALLY (2026-11-05 universality).
            post_unlock_extras(&app, &vault_root, Some(&password));
            Ok(VaultUnlockResult {
                success: true,
                vault_id: result.vault_id,
                error: String::new(),
            })
            // Note: D6 — Security level persistence is handled by the safety guard.
            // When the vault is first detected, set_security_level or a guard
            // re-init with vault_root enables disk persistence. The frontend
            // should call set_security_level after vault detection to trigger
            // the initial persist if needed.
        }
        Err(unoone_vault_core::VaultError::WrongPassword) => {
            startup_state.set_phase(startup::StartupPhase::WaitingForUnlock);
            Ok(VaultUnlockResult {
                success: false,
                vault_id: String::new(),
                error: "Wrong password".to_string(),
            })
        }
        Err(e) => {
            startup_state.set_phase(startup::StartupPhase::Error);
            Ok(VaultUnlockResult {
                success: false,
                vault_id: String::new(),
                error: format!("Unlock failed: {}", e),
            })
        }
    }
}

fn local_roots(app: &tauri::AppHandle) -> Result<(PathBuf, PathBuf), String> {
    let app_data = app
        .path()
        .app_local_data_dir()
        .map_err(|e| format!("Cannot resolve OS app-data directory: {e}"))?;
    local_install::roots(&app_data)
}

fn require_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Vault lifecycle is available only in the main window".into());
    }
    Ok(())
}

fn install_unlocked(
    app: &tauri::AppHandle,
    state: &DesktopVaultState,
    startup: &startup::StartupCoordinator,
    vault: Vault,
    root: &str,
    id: &str,
    epoch: u64,
    automatic: bool,
) -> Result<(), String> {
    // Serialize even the dev-only install path with old-session writes.
    let _installation = crate::session_commit::installation()?;
    let mut live = state.vault.lock().map_err(|_| "Vault state unavailable")?;
    if epoch != state.lock_epoch.load(Ordering::SeqCst) {
        return Err("Unlock cancelled by a lock event".into());
    }
    let mut unlocked = state
        .unlocked
        .lock()
        .map_err(|_| "Vault state unavailable")?;
    let mut vault_id = state
        .vault_id
        .lock()
        .map_err(|_| "Vault state unavailable")?;
    let mut vault_root = state
        .vault_root
        .lock()
        .map_err(|_| "Vault state unavailable")?;
    // Any successful unlock ends the launch offer, even without a Windows seal.
    let launch_install = LAUNCH_AUTO_UNLOCK.begin_install(
        automatic.then_some(epoch),
        root,
        state.lock_epoch.load(Ordering::SeqCst),
    )?;
    // Acquire every mirror before publishing anything: poison is fail-closed.
    // Register before releasing authority, using the epoch that authorized
    // installation (never sample a new epoch while a lock is pending).
    crate::semantic_memory::begin_unlock(app, &vault, root, epoch, state.vault.clone());
    *live = Some(vault);
    *unlocked = true;
    *vault_id = id.into();
    *vault_root = root.into();
    drop(launch_install);
    app.state::<llama::ModelManagerState>().resume();
    app.state::<preview::PreviewState>().resume();
    // Launcher-hang cure (2026-11-11, D1): the vault usage the status dial
    // shows is now computed here on its own thread; the worker-backed
    // `get_vault_status` command reads the snapshot instead of walking.
    spawn_vault_usage_tracker(app.clone());
    startup.set_phase_if_booting(if startup.is_local() {
        startup::StartupPhase::LimitedMode
    } else {
        startup::StartupPhase::ScanningHost
    });
    Ok(())
}

/// Post-unlock extras shared by EVERY unlock method (2026-11-05 universality
/// round: recovery-phrase and Windows unlocks previously skipped the
/// security-baseline bootstrap and the
/// assistant wake, leaving a recovery-opened package vault without a baseline
/// until a later password unlock). `password_for_seal` refreshes the DPAPI
/// session seal ONLY when the caller holds the working password — recovery
/// paths must never mint one they do not have.
fn post_unlock_extras(
    app: &tauri::AppHandle,
    vault_root: &str,
    password_for_seal: Option<&local_vault::Secret>,
) {
    // "Unlock with Windows" persistence (2026-11-05): if a session seal
    // already exists for this root the user has the feature ON — refresh the
    // stored password so a rotated password never leaves a dead seal for the
    // next launch. Refresh-only: the presence check means an unlock can
    // never silently switch the feature ON for a user who never enabled it.
    if let Some(password) = password_for_seal {
        if session_seal::session_seal_present(vault_root) {
            let _ = session_seal::seal_working_password(vault_root, &password.0);
        }
    }

    // Security-baseline bootstrap: verify_vault (and the Settings security
    // check) verify against the stored baseline, but the drive shipped
    // without one and no UI surface ever calls generate_manifest — the
    // tool's "run generate_manifest first" was a dead end the user could not
    // follow. The first successful unlock is the known-good state, so create
    // the baseline then. Best-effort only: a baseline failure must never
    // block unlocking. A baseline that pins a FOREIGN root (vault moved
    // drives — owner-caught 2026-10-21, read-aloud TTS failed closed on
    // `Missing file: \\?\D:\UNOONE\...` entries) is stale data and is
    // re-baselined here for the same trust reason.
    let baseline_path = PathBuf::from(vault_root)
        .join("VAULT")
        .join("config")
        .join("manifest.json");
    if !baseline_path.exists() || security::baseline_pinned_to_foreign_root(vault_root) {
        // Launcher-hang cure (2026-11-11, D1): this baseline spans the whole
        // vault/package tree with a per-file hash, and unlock commands were
        // SYNC Tauri commands — the full walk ran on the event-loop thread and
        // froze the WebView minutes per pass under disk contention
        // (measured: a 562 s main-thread wedge with walk+hash frames in the
        // dump). The baseline is best-effort by contract (see below), so it
        // belongs on its own thread: the unlock returns immediately and the
        // baseline lands when hashing finishes. Honest staleness here is
        // safe — verify_vault fails closed against an ABSENT baseline.
        let baseline_root = vault_root.to_owned();
        let spawned = std::thread::Builder::new()
            .name("baseline-gen".to_string())
            .spawn(move || {
                let _ = security::generate_manifest(baseline_root.clone());
                crate::boot_trace::mark("security baseline regenerated | background thread");
            });
        if spawned.is_err() {
            // Thread creation itself failed: keep the old direct call so the
            // baseline contract (exists before the next verify) stays honored.
            let _ = security::generate_manifest(vault_root.to_owned());
        }
    }

    // Universal icon fix (2026-11-07, owner directive): the window may be
    // re-shown after a lock/unlock round-trip — re-pin every window's icon
    // from the build-embedded bytes so Task View / Alt-Tab can never render
    // a stale or generic tile, whatever the shell cache holds.
    win_icon::pin_app_window_icons(app);
}

#[tauri::command]
async fn recover_local_vault(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    vault_root: String,
    recovery_phrase: String,
) -> Result<VaultUnlockResult, String> {
    require_main(&window)?;
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        recover_local_vault_blocking(epoch, app.clone(), vault_root, recovery_phrase)
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn recover_local_vault_blocking(
    epoch: u64,
    app: tauri::AppHandle,
    vault_root: String,
    recovery_phrase: String,
) -> Result<VaultUnlockResult, String> {
    let secret = local_vault::Secret::from(recovery_phrase);
    let state = app.state::<DesktopVaultState>();
    let startup = app.state::<startup::StartupCoordinator>();
    if vault_root.is_empty() {
        return Err("No vault root was supplied".into());
    }
    // Universal recovery (owner directive 2026-11-05: the reset ladder must be
    // identical for every user). The phrase path previously refused
    // package-storage installs, leaving their users with only the
    // Windows-account reset. Recovery verification reads the vault header
    // only — never mutates storage — so it runs through the SAME
    // storage-agnostic open pipeline the password and Windows unlock paths
    // already use for both kinds.
    startup.require_selected_root(std::path::Path::new(&vault_root))?;
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if state.lock_epoch.load(Ordering::SeqCst) != epoch {
        return Err("Vault operation cancelled by lock".into());
    }
    if secret.0.len() > 4096 {
        return Err("Recovery phrase exceeds limit".into());
    }
    let mut words: Vec<String> = std::str::from_utf8(&secret.0)
        .map_err(|_| "Invalid recovery phrase")?
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let mut vault = open_vault_for_unlock(&vault_root, &startup)?;
    let result = vault.unlock_with_recovery(&words);
    for word in &mut words {
        let bytes = std::mem::take(word).into_bytes();
        drop(local_vault::Secret(bytes));
    }
    let result = result.map_err(|_| "Recovery phrase could not authenticate this vault")?;
    install_unlocked(
        &app,
        &state,
        &startup,
        vault,
        &vault_root,
        &result.vault_id,
        epoch,
        false,
    )?;
    // Parity (2026-11-05): recovery unlocks run the SAME post-unlock extras
    // (baseline, wake) — no seal refresh, though: this
    // path never held the password.
    post_unlock_extras(&app, &vault_root, None);
    Ok(VaultUnlockResult {
        success: true,
        vault_id: result.vault_id,
        error: String::new(),
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WindowsUnlockStatus {
    /// A DPAPI session seal exists for this vault root from THIS Windows
    /// account — the unlock screen can offer one-click / silent unlock.
    session_seal: bool,
    /// A DPAPI-sealed recovery secret exists — "Unlock with this Windows
    /// account" recovery reset is offered on the lock screen.
    recovery_seal: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RecoveryStatus {
    recovery_enabled: bool,
    windows_reset_available: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RecoveryEnrollResult {
    success: bool,
    phrase: Vec<String>,
    windows_reset_sealed: bool,
    error: String,
}

/// Which one-click unlock options exist for this vault root right now
/// (works locked or unlocked; the unlock screen asks on mount).
#[tauri::command]
async fn windows_unlock_status(vault_root: String) -> Result<WindowsUnlockStatus, String> {
    tauri::async_runtime::spawn_blocking(move || windows_unlock_status_blocking(vault_root))
        .await
        .map_err(|_| "Vault worker failed".to_owned())?
}

fn windows_unlock_status_blocking(vault_root: String) -> Result<WindowsUnlockStatus, String> {
    if vault_root.is_empty() {
        return Err("No vault root was supplied".into());
    }
    Ok(WindowsUnlockStatus {
        session_seal: session_seal::session_seal_present(&vault_root),
        recovery_seal: session_seal::recovery_seal_present(&vault_root),
    })
}

fn open_vault_for_unlock(
    vault_root: &str,
    startup_state: &startup::StartupCoordinator,
) -> Result<Vault, String> {
    let vault_path = PathBuf::from(vault_root);
    if startup_state.is_local() {
        local_vault::open(&vault_path)
    } else {
        unoone_vault_core::Vault::open(&vault_path)
            .map_err(|e| format!("Failed to open vault: {e}"))
    }
}

/// Fresh-launch auto-unlock is offered at most ONCE per process: a manual
/// Lock + return must never silently reopen (the Lock button keeps its
/// meaning) — only the next real app launch gets the silent path.
enum LaunchAutoUnlockState {
    Fresh,
    Granted { epoch: u64, root: String },
    Claimed { epoch: u64, root: String },
    Retired,
}

struct LaunchAutoUnlock(Mutex<LaunchAutoUnlockState>);

impl LaunchAutoUnlock {
    const fn new() -> Self {
        Self(Mutex::new(LaunchAutoUnlockState::Fresh))
    }

    fn consume(&self, epoch: u64, root: &str, seal_present: bool) -> Option<String> {
        let mut state = self.0.lock().ok()?;
        if !matches!(*state, LaunchAutoUnlockState::Fresh) {
            return None;
        }
        *state = LaunchAutoUnlockState::Retired;
        if root.is_empty() || !seal_present {
            return None;
        }
        *state = LaunchAutoUnlockState::Granted {
            epoch,
            root: root.into(),
        };
        // String transport preserves all u64 bits across JavaScript IPC.
        Some(epoch.to_string())
    }

    fn claim(&self, ticket: &str, root: &str, current_epoch: u64) -> Result<u64, String> {
        let mut state = self.0.lock().map_err(|_| "Launch allowance unavailable")?;
        match &*state {
            LaunchAutoUnlockState::Granted {
                epoch,
                root: granted_root,
            } if ticket == epoch.to_string() && root == granted_root && current_epoch == *epoch => {
                let epoch = *epoch;
                *state = LaunchAutoUnlockState::Claimed {
                    epoch,
                    root: root.into(),
                };
                Ok(epoch)
            }
            _ => Err("Automatic Windows unlock cancelled or already used".into()),
        }
    }

    fn begin_install(
        &self,
        automatic_epoch: Option<u64>,
        root: &str,
        current_epoch: u64,
    ) -> Result<std::sync::MutexGuard<'_, LaunchAutoUnlockState>, String> {
        let mut state = self.0.lock().map_err(|_| "Launch allowance unavailable")?;
        if let Some(expected) = automatic_epoch {
            if !matches!(&*state, LaunchAutoUnlockState::Claimed { epoch, root: granted_root }
                if *epoch == expected && current_epoch == expected && granted_root == root)
            {
                return Err("Automatic Windows unlock cancelled before installation".into());
            }
        }
        *state = LaunchAutoUnlockState::Retired;
        // Hold through publication: retirement cannot slip between validating
        // the ticket and installing the session. No slow unlock work here.
        Ok(state)
    }

    fn retire(&self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = LaunchAutoUnlockState::Retired;
    }
}

static LAUNCH_AUTO_UNLOCK: LaunchAutoUnlock = LaunchAutoUnlock::new();

#[cfg(test)]
mod launch_auto_unlock_tests {
    use super::LaunchAutoUnlock;

    #[test]
    fn fresh_launch_ticket_is_root_bound_and_one_shot() {
        let gate = LaunchAutoUnlock::new();
        let ticket = gate.consume(7, "root", true).unwrap();
        assert!(gate.consume(7, "root", true).is_none());
        assert!(gate.claim(&ticket, "other", 7).is_err());
        assert!(gate.claim("forged", "root", 7).is_err());
        assert_eq!(gate.claim(&ticket, "root", 7).unwrap(), 7);
        assert!(gate.claim(&ticket, "root", 7).is_err());
        drop(gate.begin_install(Some(7), "root", 7).unwrap());
        assert!(gate.begin_install(Some(7), "root", 7).is_err());
    }

    #[test]
    fn retirement_revokes_granted_ticket_before_renderer_sees_lock() {
        let gate = LaunchAutoUnlock::new();
        let ticket = gate.consume(7, "root", true).unwrap();
        gate.retire();
        // The renderer still has its grant; no renderer event is needed.
        assert!(gate.claim(&ticket, "root", 7).is_err());
        assert!(gate.claim(&ticket, "root", 8).is_err());
    }

    #[test]
    fn lock_after_claim_prevents_installation() {
        let gate = LaunchAutoUnlock::new();
        let ticket = gate.consume(7, "root", true).unwrap();
        let epoch = gate.claim(&ticket, "root", 7).unwrap();
        gate.retire();
        assert!(gate.begin_install(Some(epoch), "root", 7).is_err());
        assert!(gate.begin_install(Some(epoch), "root", 8).is_err());
    }

    #[test]
    fn original_epoch_is_required_at_claim_and_installation() {
        let gate = LaunchAutoUnlock::new();
        let ticket = gate.consume(u64::MAX - 1, "root", true).unwrap();
        assert!(gate.claim(&ticket, "root", u64::MAX).is_err());
        let epoch = gate.claim(&ticket, "root", u64::MAX - 1).unwrap();
        assert!(gate.begin_install(Some(epoch), "root", u64::MAX).is_err());
    }

    #[test]
    fn explicit_unlock_stays_available_and_retires_automatic_ticket() {
        let gate = LaunchAutoUnlock::new();
        let ticket = gate.consume(0, "root", true).unwrap();
        gate.claim(&ticket, "root", 0).unwrap();
        drop(gate.begin_install(None, "root", 0).unwrap());
        assert!(gate.begin_install(Some(0), "root", 0).is_err());
        gate.retire();
        drop(gate.begin_install(None, "root", 1).unwrap());
    }

    #[test]
    fn missing_seal_or_retirement_denies_until_a_fresh_process() {
        let gate = LaunchAutoUnlock::new();
        assert!(gate.consume(0, "root", false).is_none());
        assert!(gate.consume(0, "root", true).is_none());
        let retired = LaunchAutoUnlock::new();
        retired.retire();
        assert!(retired.consume(0, "root", true).is_none());
        assert!(LaunchAutoUnlock::new().consume(0, "", true).is_none());
        assert!(LaunchAutoUnlock::new().consume(0, "root", true).is_some());
    }
}

#[tauri::command]
async fn consume_launch_auto_unlock(
    vault_root: String,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<Option<String>, String> {
    require_main(&window)?;
    // Capture before dispatch, not when a delayed automatic request arrives.
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<startup::StartupCoordinator>()
            .require_selected_root(std::path::Path::new(&vault_root))?;
        Ok(LAUNCH_AUTO_UNLOCK.consume(
            epoch,
            &vault_root,
            session_seal::session_seal_present(&vault_root),
        ))
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

/// Automatic unlock presents the once-issued native ticket. Explicit user
/// Windows unlock below never uses this command or borrows its permission.
#[tauri::command]
async fn unlock_vault_windows_auto(
    vault_root: String,
    launch_ticket: String,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<VaultUnlockResult, String> {
    require_main(&window)?;
    let epoch = LAUNCH_AUTO_UNLOCK.claim(
        &launch_ticket,
        &vault_root,
        app.state::<DesktopVaultState>()
            .lock_epoch
            .load(Ordering::SeqCst),
    )?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        let startup_state = app.state::<startup::StartupCoordinator>();
        unlock_vault_windows_blocking(epoch, vault_root, state, startup_state, app.clone(), true)
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

/// One-click unlock from the DPAPI session seal. Same admission pipeline as
/// the password unlock (fail-closed root validation, operation lock, epoch
/// guard); the unsealed password goes through the ordinary Argon2id path, so
/// a tampered or moved seal fails exactly like a wrong password.
#[tauri::command]
async fn unlock_vault_windows(
    vault_root: String,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<VaultUnlockResult, String> {
    require_main(&window)?;
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        let startup_state = app.state::<startup::StartupCoordinator>();
        unlock_vault_windows_blocking(epoch, vault_root, state, startup_state, app.clone(), false)
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn unlock_vault_windows_blocking(
    epoch: u64,
    vault_root: String,
    state: tauri::State<'_, DesktopVaultState>,
    startup_state: tauri::State<'_, startup::StartupCoordinator>,
    app: tauri::AppHandle,
    automatic: bool,
) -> Result<VaultUnlockResult, String> {
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if state.lock_epoch.load(Ordering::SeqCst) != epoch {
        return Err("Vault operation cancelled by lock".into());
    }
    startup_state.require_selected_root(std::path::Path::new(&vault_root))?;
    let Some(sealed_password) = session_seal::unseal_working_password(&vault_root) else {
        startup_state.set_phase(startup::StartupPhase::WaitingForUnlock);
        return Err("No Windows seal is available for this vault — unlock with your password once to re-enable it".into());
    };
    startup_state.set_phase(startup::StartupPhase::Unlocking);
    let sealed_string = String::from_utf8(sealed_password).map_err(|_| {
        "The Windows seal did not round-trip as text; unlock with your password".to_string()
    });
    let password = local_vault::Secret::from(sealed_string?);
    let mut vault = open_vault_for_unlock(&vault_root, &startup_state)?;
    match vault.unlock(&password.0) {
        Ok(result) => {
            install_unlocked(
                &app,
                &state,
                &startup_state,
                vault,
                &vault_root,
                &result.vault_id,
                epoch,
                automatic,
            )?;
            // Keep the seal fresh (it stores the password; re-derive is a
            // no-op unless the vault is on a rotated password) + the shared
            // unlock extras, same as every other unlock method (2026-11-05).
            post_unlock_extras(&app, &vault_root, Some(&password));
            Ok(VaultUnlockResult {
                success: true,
                vault_id: result.vault_id,
                error: String::new(),
            })
        }
        Err(_) => {
            // A stale/unusable seal must never block the password path: drop
            // it and tell the user to unlock once with the password.
            startup_state.set_phase(startup::StartupPhase::WaitingForUnlock);
            session_seal::clear_seal(&vault_root);
            Ok(VaultUnlockResult {
                success: false,
                vault_id: String::new(),
                error: "The Windows unlock did not match this vault. Unlock with your password once to re-enable it.".to_string(),
            })
        }
    }
}

/// Rung-2 local recovery: "Unlock with this Windows account". Unseals the
/// DPAPI recovery secret, goes through vault-core's verified recovery
/// unlock, and installs the session exactly like the recovery-phrase path.
#[tauri::command]
async fn unlock_vault_windows_recovery(
    vault_root: String,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<VaultUnlockResult, String> {
    require_main(&window)?;
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        let startup_state = app.state::<startup::StartupCoordinator>();
        unlock_vault_windows_recovery_blocking(epoch, vault_root, state, startup_state, app.clone())
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn unlock_vault_windows_recovery_blocking(
    epoch: u64,
    vault_root: String,
    state: tauri::State<'_, DesktopVaultState>,
    startup_state: tauri::State<'_, startup::StartupCoordinator>,
    app: tauri::AppHandle,
) -> Result<VaultUnlockResult, String> {
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if state.lock_epoch.load(Ordering::SeqCst) != epoch {
        return Err("Vault operation cancelled by lock".into());
    }
    startup_state.require_selected_root(std::path::Path::new(&vault_root))?;
    let Some(secret) = session_seal::unseal_recovery_secret(&vault_root) else {
        startup_state.set_phase(startup::StartupPhase::WaitingForUnlock);
        return Err("No Windows-account recovery is enrolled for this vault — use your recovery phrase or password".into());
    };
    startup_state.set_phase(startup::StartupPhase::Unlocking);
    if secret.len() != unoone_vault_core::crypto::RECOVERY_SECRET_LEN {
        startup_state.set_phase(startup::StartupPhase::WaitingForUnlock);
        session_seal::clear_seal(&vault_root);
        return Err("The sealed recovery material is malformed; it was removed. Use your recovery phrase or password".into());
    }
    let mut secret_bytes = [0u8; unoone_vault_core::crypto::RECOVERY_SECRET_LEN];
    secret_bytes.copy_from_slice(&secret);
    let words = unoone_vault_core::recovery::secret_to_words(&secret_bytes);
    let words_memory: Vec<local_vault::Secret> = words
        .iter()
        .map(|w| local_vault::Secret::from(w.clone()))
        .collect();
    let mut vault = open_vault_for_unlock(&vault_root, &startup_state)?;
    let words_vec: Vec<String> = words.to_vec();
    let result =
        vault.unlock_with_recovery(&words_vec).map_err(|_| {
            // The seal cannot authenticate this vault (vault rotated without
            // re-enrollment): drop it rather than leave a dead reset button.
            session_seal::clear_seal(&vault_root);
            "The Windows-account recovery could not authenticate this vault. Use your recovery phrase or password.".to_string()
        });
    drop(words_memory);
    let result = result?;
    install_unlocked(
        &app,
        &state,
        &startup_state,
        vault,
        &vault_root,
        &result.vault_id,
        epoch,
        false,
    )?;
    // Parity (2026-11-05): same post-unlock extras as every other unlock
    // method — no seal refresh (this path held only the recovery secret).
    post_unlock_extras(&app, &vault_root, None);
    Ok(VaultUnlockResult {
        success: true,
        vault_id: result.vault_id,
        error: String::new(),
    })
}

/// Recovery-phrase status of the unlocked vault + whether the Windows-account
/// reset factor is sealed for this root.
#[tauri::command]
async fn recovery_status(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<RecoveryStatus, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = state
        .vault_root
        .lock()
        .map(|root| root.clone())
        .unwrap_or_default();
    tauri::async_runtime::spawn_blocking(move || {
        let vault = vault_arc.lock().map_err(|_| "Vault state unavailable")?;
        let header = vault
            .as_ref()
            .ok_or("Vault is not unlocked")?
            .header()
            .ok_or("No vault header")?;
        Ok(RecoveryStatus {
            recovery_enabled: header.recovery_enabled,
            windows_reset_available: session_seal::recovery_seal_present(&vault_root),
        })
    })
    .await
    .map_err(|e| format!("Recovery status worker failed: {}", e))?
}

/// Enroll (or re-issue) the recovery phrase on the unlocked vault. The user
/// re-types their password once as authority; the phrase is shown exactly
/// once; the DPAPI Rung-2 seal is (re-)written best-effort in the same step.
/// Universal password change (2026-11-05 universality round). The unlock
/// screen promised "set a new password from Settings (Change password) once
/// inside" but no surface existed — the promise now ships for real, on BOTH
/// storage kinds through the SAME storage-agnostic open pipeline. The master
/// key is NOT rotated (vault-core re-wraps it with the new password), so:
/// the recovery phrase stays valid exactly as enrolled; the DPAPI session
/// seal holds the OLD password and is re-sealed per the contract in
/// session_seal.rs; the caller's live session stays valid (same master key).
#[tauri::command]
async fn change_vault_password(
    vault_root: String,
    current_password: String,
    new_password: String,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    require_main(&window)?;
    let app = window.app_handle().clone();
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        let startup_state = app.state::<startup::StartupCoordinator>();
        change_vault_password_blocking(
            epoch,
            vault_root,
            current_password,
            new_password,
            state,
            startup_state,
        )
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn change_vault_password_blocking(
    epoch: u64,
    vault_root: String,
    current_password: String,
    new_password: String,
    state: tauri::State<'_, DesktopVaultState>,
    startup_state: tauri::State<'_, startup::StartupCoordinator>,
) -> Result<(), String> {
    if !*state
        .unlocked
        .lock()
        .map_err(|_| "Vault state unavailable")?
    {
        return Err("Unlock the vault before changing the password".into());
    }
    if vault_root.is_empty() {
        return Err("No vault root was supplied".into());
    }
    if current_password.len() > 4096 || new_password.len() > 4096 {
        return Err("Password exceeds 4096-byte input limit".into());
    }
    if new_password.len() < 8 {
        return Err("New password must be at least 8 characters".into());
    }
    let current = local_vault::Secret::from(current_password);
    let fresh = local_vault::Secret::from(new_password);
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if !state.is_unlocked_mirror() || state.lock_epoch.load(Ordering::SeqCst) != epoch {
        return Err("Vault operation cancelled by lock".into());
    }
    startup_state.require_selected_root(std::path::Path::new(&vault_root))?;
    let mut vault = open_vault_for_unlock(&vault_root, &startup_state)?;
    vault
        .change_password(&current.0, &fresh.0)
        .map_err(|_| "Current password did not authenticate this vault")?;
    drop(vault); // session never re-installed: the live vault already holds the same master key
                 // session_seal.rs contract: a rotating act must never leave a stale
                 // password in the seal. Re-seal when the feature is ON (recovery seal
                 // holds the recovery secret, which change_password preserves — it stays).
    if session_seal::session_seal_present(&vault_root) {
        let _ = session_seal::seal_working_password(&vault_root, &fresh.0);
    }
    Ok(())
}

#[tauri::command]
async fn enroll_recovery(
    password: String,
    window: tauri::WebviewWindow,
) -> Result<RecoveryEnrollResult, String> {
    require_main(&window)?;
    let app = window.app_handle().clone();
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        enroll_recovery_blocking(epoch, password, state)
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn enroll_recovery_blocking(
    epoch: u64,
    password: String,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<RecoveryEnrollResult, String> {
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if state.lock_epoch.load(Ordering::SeqCst) != epoch {
        return Err("Vault operation cancelled by lock".into());
    }
    if !*state
        .unlocked
        .lock()
        .map_err(|_| "Vault state unavailable")?
    {
        return Err("Unlock the vault before enrolling recovery".into());
    }
    let password = local_vault::Secret::from(password);
    if password.0.len() > 4096 {
        return Err("Password exceeds 4096-byte input limit".into());
    }
    let vault_root = state
        .vault_root
        .lock()
        .map_err(|_| "Vault state unavailable")?
        .clone();
    let mut vault = state.vault.lock().map_err(|_| "Vault state unavailable")?;
    let vault = vault.as_mut().ok_or("Vault is not unlocked")?;
    let phrase = match vault.enable_recovery_now(&password.0) {
        Ok(phrase) => phrase,
        Err(unoone_vault_core::VaultError::WrongPassword) => {
            return Ok(RecoveryEnrollResult {
                success: false,
                phrase: Vec::new(),
                windows_reset_sealed: false,
                error: "That is not the current vault password — nothing was changed".to_string(),
            });
        }
        Err(e) => return Err(format!("Recovery enrollment failed: {e}")),
    };
    let words: Vec<String> = phrase
        .phrase()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let secret = *phrase.secret();
    // Seal for Rung 2 after the crypto-level enroll succeeded. Best effort:
    // the phrase itself is the primary factor; the DPAPI copy is a bonus.
    let windows_reset_sealed = session_seal::seal_recovery_secret(&vault_root, &secret).is_ok();
    Ok(RecoveryEnrollResult {
        success: true,
        phrase: words,
        windows_reset_sealed,
        error: String::new(),
    })
}

/// Toggle ON for "Unlock with Windows": verify the password against the
/// header (we never seal an unverifiable guess), then DPAPI-seal it. The
/// vault data itself is untouched — nothing about the encryption changes.
#[tauri::command]
async fn enable_windows_unlock(
    password: String,
    window: tauri::WebviewWindow,
) -> Result<RecoveryEnrollResult, String> {
    require_main(&window)?;
    let app = window.app_handle().clone();
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        enable_windows_unlock_blocking(epoch, password, state)
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn enable_windows_unlock_blocking(
    epoch: u64,
    password: String,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<RecoveryEnrollResult, String> {
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if state.lock_epoch.load(Ordering::SeqCst) != epoch {
        return Err("Vault operation cancelled by lock".into());
    }
    if !*state
        .unlocked
        .lock()
        .map_err(|_| "Vault state unavailable")?
    {
        return Err("Unlock the vault before enabling Windows unlock".into());
    }
    let password = local_vault::Secret::from(password);
    if password.0.is_empty() || password.0.len() > 4096 {
        return Err("Password must be 1-4096 bytes".into());
    }
    let vault_root = state
        .vault_root
        .lock()
        .map_err(|_| "Vault state unavailable")?
        .clone();
    {
        let vault = state.vault.lock().map_err(|_| "Vault state unavailable")?;
        let header = vault
            .as_ref()
            .ok_or("Vault is not unlocked")?
            .header()
            .ok_or("No vault header")?;
        if header.unlock_with_password(&password.0).is_err() {
            return Ok(RecoveryEnrollResult {
                success: false,
                phrase: Vec::new(),
                windows_reset_sealed: false,
                error: "That is not the current vault password — the seal was not written"
                    .to_string(),
            });
        }
    }
    session_seal::seal_working_password(&vault_root, &password.0)
        .map_err(|e| format!("The Windows seal could not be written: {e}"))?;
    Ok(RecoveryEnrollResult {
        success: true,
        phrase: Vec::new(),
        windows_reset_sealed: session_seal::recovery_seal_present(&vault_root),
        error: String::new(),
    })
}

/// Toggle OFF for "Unlock with Windows": delete the DPAPI seal. Honest
/// semantics — the vault keeps working exactly as before, Windows unlock
/// simply stops being offered and the sealed material is destroyed.
#[tauri::command]
async fn disable_windows_unlock(
    vault_root: String,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    require_main(&window)?;
    tauri::async_runtime::spawn_blocking(move || disable_windows_unlock_blocking(vault_root))
        .await
        .map_err(|_| "Vault worker failed".to_owned())?
}

fn disable_windows_unlock_blocking(vault_root: String) -> Result<(), String> {
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if vault_root.is_empty() {
        return Err("No vault root was supplied".into());
    }
    session_seal::clear_seal(&vault_root);
    Ok(())
}

#[tauri::command]
async fn resume_local_vault(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    password: String,
) -> Result<(), String> {
    require_main(&window)?;
    tauri::async_runtime::spawn_blocking(move || resume_local_vault_blocking(app.clone(), password))
        .await
        .map_err(|_| "Vault worker failed".to_owned())?
}

fn resume_local_vault_blocking(app: tauri::AppHandle, password: String) -> Result<(), String> {
    let password = local_vault::Secret::from(password);
    if !app.state::<startup::StartupCoordinator>().is_local() {
        return Err("Resume is local-only".into());
    }
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    let (root, pending) = local_roots(&app)?;
    local_vault::resume(&root, &pending, &password.0)
}

#[tauri::command]
async fn restore_new_local_vault(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    backup_path: String,
    password: String,
    retire_original: bool,
) -> Result<usize, String> {
    let password = local_vault::Secret::from(password);
    require_main(&window)?;
    if !retire_original || !app.state::<startup::StartupCoordinator>().is_local() {
        return Err("Confirm a single writable installation and start in local mode".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let _operation = local_vault::OPERATIONS
            .lock()
            .map_err(|_| "Vault operation unavailable")?;
        let state = app.state::<DesktopVaultState>();
        if state
            .vault
            .lock()
            .map_err(|_| "Vault state unavailable")?
            .is_some()
            || *state
                .unlocked
                .lock()
                .map_err(|_| "Vault state unavailable")?
        {
            return Err("Restore is unavailable while a vault is open".into());
        }
        let (root, pending) = local_roots(&app)?;
        local_vault::restore_new(
            &root,
            &pending,
            std::path::Path::new(&backup_path),
            &password.0,
        )
    })
    .await
    .map_err(|_| "Restore interrupted; retry detection before continuing".to_owned())?
}

#[tauri::command]
async fn backup_local_vault(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    vault_root: Option<String>,
    test_password: Option<String>,
) -> Result<String, String> {
    require_main(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let secret = test_password.map(local_vault::Secret::from);
        let path = backup_local_vault_blocking(app.clone(), vault_root)?;
        if let Some(secret) = secret {
            let completed = std::path::PathBuf::from(&path);
            local_vault::seal_tested_backup(&completed, &secret.0).map_err(|e| {
                format!("Backup copied to {path}, but its recovery test failed: {e}")
            })?;
        }
        Ok::<String, String>(path)
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn backup_local_vault_blocking(
    app: tauri::AppHandle,
    vault_root: Option<String>,
) -> Result<String, String> {
    let startup_state = app.state::<startup::StartupCoordinator>();
    // Universal backup (2026-11-05): the package lane previously refused with
    // "local-only" — but a package vault is exactly the storage whose loss is
    // most likely. Both kinds get the SAME encrypted-copy discipline; only the
    // verification open differs (local-install identity vs. vault-core open).
    if !startup_state.is_local() {
        let root = vault_root
            .filter(|r| !r.is_empty())
            .ok_or("No vault root was supplied")?;
        startup_state.require_selected_root(std::path::Path::new(&root))?;
        let _operation = local_vault::OPERATIONS
            .lock()
            .map_err(|_| "Vault operation unavailable")?;
        if *app
            .state::<DesktopVaultState>()
            .unlocked
            .lock()
            .map_err(|_| "Vault state unavailable")?
        {
            return Err("Lock the vault before creating an encrypted backup".into());
        }
        let backup_root = app
            .path()
            .app_local_data_dir()
            .map_err(|e| format!("Cannot resolve OS app-data directory: {e}"))?
            .join("local-backups");
        local_install::private_dir(&backup_root)?;
        let destination = backup_root.join(uuid::Uuid::new_v4().to_string());
        local_vault::backup_package(std::path::Path::new(&root), &destination)?;
        return Ok(destination.display().to_string());
    }
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    if *app
        .state::<DesktopVaultState>()
        .unlocked
        .lock()
        .map_err(|_| "Vault state unavailable")?
    {
        return Err("Lock the vault before creating an encrypted backup".into());
    }
    let (root, _) = local_roots(&app)?;
    let backup_root = root
        .parent()
        .ok_or("Missing app-data parent")?
        .join("local-backups");
    local_install::private_dir(&backup_root)?;
    let destination = backup_root.join(uuid::Uuid::new_v4().to_string());
    local_vault::backup(&root, &destination)?;
    Ok(destination.display().to_string())
}

/// PROTOTYPE ONLY — auto-setup/unlock bypass for developer testing.
/// Compiled ONLY when `unoone-power/dev-bypass` feature is on (never in
/// release/CI artifacts), and enabled ONLY when `UNOONE_DEV_BYPASS=1` is
/// present in the environment. Even then, it performs the real encrypted
/// vault setup/open — it just skips the interactive password prompt.
#[cfg(feature = "dev-bypass")]
#[tauri::command]
fn dev_bypass_unlock(
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
    startup_state: tauri::State<'_, startup::StartupCoordinator>,
) -> Result<VaultUnlockResult, String> {
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    // Gate 1: env must be set.
    if std::env::var("UNOONE_DEV_BYPASS").as_deref() != Ok("1") {
        return Ok(VaultUnlockResult {
            success: false,
            vault_id: String::new(),
            error: "UNOONE_DEV_BYPASS is not enabled".to_string(),
        });
    }

    // Gate 2: find the vault root the same way detect_vault does.
    let drives = scan_removable_drives();
    let mut found_root: Option<String> = None;
    let mut found_vault_id: Option<String> = None;
    for drive_root in drives {
        let Some(candidate) = startup::normalize_candidate_root(std::path::Path::new(&drive_root))
        else {
            continue;
        };
        let report = unoone_usb_manifest::validate_package(
            &candidate,
            unoone_usb_manifest::ValidationScope::DesktopLaunch,
        );
        if let Some(package) = report.package {
            startup_state.connect(&package);
            found_root = Some(package.root.to_string_lossy().to_string());
            found_vault_id = Some(package.vault_id);
            break;
        }
    }

    let vault_root = match found_root {
        Some(r) => r,
        None => {
            return Ok(VaultUnlockResult {
                success: false,
                vault_id: String::new(),
                error: "No valid UnoOne package was found on this machine".to_string(),
            });
        }
    };

    let dev_password =
        std::env::var("UNOONE_DEV_PASSWORD").unwrap_or_else(|_| "dev-unlock-2026".to_string());

    // Gate 3: if no vault header exists yet, create one first (first-use).
    let vault_path = PathBuf::from(&vault_root);
    #[cfg(feature = "dev-bypass")]
    fn vault_has_header(vault_root: &std::path::Path) -> bool {
        vault_root
            .join("VAULT")
            .join("header")
            .join("header_a.json")
            .exists()
            || vault_root
                .join("VAULT")
                .join("header")
                .join("header_b.json")
                .exists()
    }
    if !vault_has_header(&vault_path) {
        // The package identity was already validated at Gate 2; its vault id
        // is carried through (the legacy validate_vault_root re-validation
        // no longer exists since the pendrive-removal round).
        let package_vault_id = found_vault_id.unwrap_or_default();
        match unoone_vault_core::Vault::create_with_vault_id(
            &vault_path,
            dev_password.as_bytes(),
            &package_vault_id,
        ) {
            Ok(_) => {
                startup_state.set_phase(startup::StartupPhase::ScanningHost);
            }
            Err(e) => {
                return Ok(VaultUnlockResult {
                    success: false,
                    vault_id: String::new(),
                    error: format!("Dev-mode vault creation failed: {}", e),
                });
            }
        }
    }

    // Gate 4: open + unlock with dev password.
    let mut vault = unoone_vault_core::Vault::open(&vault_path)
        .map_err(|e| format!("Failed to open vault: {}", e))?;
    match vault.unlock(dev_password.as_bytes()) {
        Ok(result) => {
            install_unlocked(
                &app,
                &state,
                &startup_state,
                vault,
                &vault_root,
                &result.vault_id,
                epoch,
                false,
            )?;
            Ok(VaultUnlockResult {
                success: true,
                vault_id: result.vault_id,
                error: String::new(),
            })
        }
        Err(e) => Ok(VaultUnlockResult {
            success: false,
            vault_id: String::new(),
            error: format!("Dev-mode unlock failed: {}", e),
        }),
    }
}

#[tauri::command]
async fn setup_vault(
    password: String,
    profile_name: Option<String>,
    vault_root: String,
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<VaultSetupResult, String> {
    require_main(&window)?;
    tauri::async_runtime::spawn_blocking(move || {
        let startup_state = app.state::<startup::StartupCoordinator>();
        setup_vault_blocking(
            password,
            profile_name,
            vault_root,
            app.clone(),
            startup_state,
        )
    })
    .await
    .map_err(|_| "Vault worker failed".to_owned())?
}

fn setup_vault_blocking(
    password: String,
    profile_name: Option<String>,
    vault_root: String,
    app: tauri::AppHandle,
    startup_state: tauri::State<'_, startup::StartupCoordinator>,
) -> Result<VaultSetupResult, String> {
    let password = local_vault::Secret::from(password);
    let _operation = local_vault::OPERATIONS
        .lock()
        .map_err(|_| "Vault operation unavailable")?;
    startup_state.require_selected_root(std::path::Path::new(&vault_root))?;
    if startup_state.is_local() {
        let (root, pending) = local_roots(&app)?;
        let result = local_vault::create(&root, &pending, &password.0)?;
        startup_state.connect_local(
            &root,
            &result.vault_id,
            startup::StartupPhase::WaitingForUnlock,
        );
        return Ok(VaultSetupResult {
            success: true,
            vault_id: result.vault_id,
            recovery_key: result.recovery_phrase.join(" "),
            error: String::new(),
        });
    }
    // Profile name is accepted for forward compatibility; the vault header
    // does not store it yet.
    let _ = &profile_name;
    if password.0.len() < 8 || password.0.len() > 4096 {
        // The 4096-byte cap is UNIVERSAL (owner directive 2026-11-05): every
        // unlock path and the DPAPI seals reject >4096 bytes, so accepting a
        // longer password at creation would trap the user in a vault they can
        // never open. The local lane always enforced this; the package lane
        // was missing it.
        return Ok(VaultSetupResult {
            success: false,
            vault_id: String::new(),
            recovery_key: String::new(),
            error: "Password must be at least 8 characters and no more than 4096 bytes".to_string(),
        });
    }

    if vault_root.is_empty() {
        return Ok(VaultSetupResult {
            success: false,
            vault_id: String::new(),
            recovery_key: String::new(),
            error: "No vault root specified".to_string(),
        });
    }

    // Universal staged creation (2026-11-05): a package creation that crashed
    // mid-write used to leave a malformed VAULT the user could neither open
    // nor create over — a permanent brick for zero user data. Creation now
    // completes inside a private `.unoone-pending-*` staging directory and is
    // published by rename/merge afterwards, so an interrupted attempt never
    // leaves a half-written vault in place. A leftover pending can hold at
    // most a VIRGIN vault (it is never unlockable before publication), so an
    // openable leftover is finished in place and an unopenable one is debris.
    let vault_path = PathBuf::from(&vault_root);
    let vault_dir = vault_path.join("VAULT");
    // Legacy package identity must still validate before any creation step.
    let package = unoone_usb_manifest::validate_package(
        &vault_path,
        unoone_usb_manifest::ValidationScope::PackageIdentity,
    )
    .package
    .ok_or("Legacy package identity must validate before setup")?;
    if vault_dir.join("header").join("header_a.json").exists()
        || vault_dir.join("header").join("header_b.json").exists()
    {
        return Ok(VaultSetupResult {
            success: false,
            vault_id: String::new(),
            recovery_key: String::new(),
            error: "This package vault is already initialized — unlock it with its password, or use the recovery ladder (recovery phrase / Windows-account reset) on the unlock screen.".to_string(),
        });
    }
    // A shipped identity must match the package being created into; refuse a
    // different one rather than silently overwriting anything.
    if let Ok(existing_id) = std::fs::read_to_string(vault_dir.join("identity").join("vault.id")) {
        if existing_id.trim() != package.vault_id {
            return Ok(VaultSetupResult {
                success: false,
                vault_id: String::new(),
                recovery_key: String::new(),
                error: "Refusing to overwrite an existing vault identity (existing hash differs). Nothing was changed.".to_string(),
            });
        }
    }
    // Resolve leftovers from previous interrupted attempts BEFORE staging a
    // fresh one: openable pending = finish it; unopenable = virgin debris.
    if let Ok(entries) = std::fs::read_dir(&vault_path) {
        let pendings: Vec<std::path::PathBuf> = entries
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".unoone-pending-")
            })
            .map(|e| e.path())
            .collect();
        let mut openable: Vec<std::path::PathBuf> = Vec::new();
        for pending in &pendings {
            if unoone_vault_core::Vault::open(pending).is_ok() {
                openable.push(pending.clone());
            } else {
                let _ = std::fs::remove_dir_all(pending);
            }
        }
        if openable.len() == 1 {
            let pending = openable.remove(0);
            let outcome = if vault_dir.exists() {
                merge_vault_tree(&pending.join("VAULT"), &vault_dir)
            } else {
                std::fs::rename(pending.join("VAULT"), &vault_dir)
                    .map_err(|e| format!("Interrupted creation could not be published: {e}"))
            };
            let _ = std::fs::remove_dir_all(&pending);
            return Ok(match outcome {
                Ok(()) => VaultSetupResult {
                    success: false,
                    vault_id: String::new(),
                    recovery_key: String::new(),
                    error: "An earlier interrupted creation was completed. Unlock it with its ORIGINAL password — the password you chose in that attempt, not the one just entered.".to_string(),
                },
                Err(e) => VaultSetupResult {
                    success: false,
                    vault_id: String::new(),
                    recovery_key: String::new(),
                    error: format!("Interrupted creation recovery failed: {e}"),
                },
            });
        }
        if openable.len() > 1 {
            // Two openable pendings would be two competing virgin vaults —
            // keep both untouched and say so (fail closed, never choose).
            return Ok(VaultSetupResult {
                success: false,
                vault_id: String::new(),
                recovery_key: String::new(),
                error: "Multiple interrupted creations exist; nothing was changed. Contact support with the app's diagnostics export.".to_string(),
            });
        }
    }
    let pending = vault_path.join(format!(".unoone-pending-{}", uuid::Uuid::new_v4()));
    match unoone_vault_core::Vault::create_with_vault_id(&pending, &password.0, &package.vault_id) {
        Ok(result) => {
            let outcome = if vault_dir.exists() {
                merge_vault_tree(&pending.join("VAULT"), &vault_dir)
            } else {
                std::fs::rename(pending.join("VAULT"), &vault_dir)
                    .map_err(|e| format!("Vault publication interrupted: {e}"))
            };
            match outcome {
                Ok(()) => {
                    let _ = std::fs::remove_dir_all(&pending);
                    Ok(VaultSetupResult {
                        success: true,
                        vault_id: result.vault_id,
                        recovery_key: result.recovery_phrase.join(" "),
                        error: String::new(),
                    })
                }
                Err(e) => Ok(VaultSetupResult {
                    success: false,
                    vault_id: String::new(),
                    recovery_key: String::new(),
                    error: format!("Vault creation failed: {e}"),
                }),
            }
        }
        Err(unoone_vault_core::VaultError::InvalidPassword(msg)) => {
            let _ = std::fs::remove_dir_all(&pending); // virgin staging dir, nothing valuable
            Ok(VaultSetupResult {
                success: false,
                vault_id: String::new(),
                recovery_key: String::new(),
                error: msg,
            })
        }
        Err(e) => Ok(VaultSetupResult {
            success: false,
            vault_id: String::new(),
            recovery_key: String::new(),
            // The staged attempt is retained (never deleted mid-flight); the
            // next setup call finishes or cleans it automatically.
            error: format!("Vault creation failed: {}", e),
        }),
    }
}

/// Publication merge for staged creation when the target VAULT already
/// exists (a packaged identity ships before the header is created). Files
/// are created-new with fsync; an existing file must be byte-identical or
/// the merge refuses. Directory structure merges recursively.
fn merge_vault_tree(from: &std::path::Path, to: &std::path::Path) -> Result<(), String> {
    for entry in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            if !dst.exists() {
                local_install::claim_private_dir(&dst)?;
            }
            merge_vault_tree(&src, &dst)?;
        } else if dst.exists() {
            let existing = std::fs::read(&dst).map_err(|e| e.to_string())?;
            let incoming = std::fs::read(&src).map_err(|e| e.to_string())?;
            if existing != incoming {
                return Err(format!(
                    "Refusing to overwrite existing vault file {}",
                    dst.display()
                ));
            }
        } else {
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dst)
                .map_err(|e| e.to_string())?;
            let mut input = std::fs::File::open(&src).map_err(|e| e.to_string())?;
            std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
            output.sync_all().map_err(|e| e.to_string())?;
        }
    }
    std::fs::File::open(to).and_then(|d| d.sync_all()).ok();
    Ok(())
}

/// Close admission before terminating owned work. The vault is dropped first so
/// a concurrent chat cannot register a new run after the cancellation sweep.
/// `keep_model` separates lock paths from teardown paths (owner directive
/// 2026-10-22, superseding the 2026-10-12 split): EVERY lock — manual and
/// auto — keeps the loaded model server alive so re-login never waits for a
/// reload; the weights are public drive assets, not vault data behind the
/// lock. Only full teardowns pass `keep_model=false`: process exit and
/// pen-drive/storage removal (the weights physically leave the machine).
/// Agent work, recording and the vault close identically in all cases; only
/// the model lifecycle differs.
fn stop_desktop_work(app: &tauri::AppHandle, keep_model: bool) {
    let close_epoch = app.state::<DesktopVaultState>().emergency_lock();
    if keep_model {
        app.state::<llama::ModelManagerState>()
            .interrupt_candidate();
    }
    // Admission is closed (vault dropped): cancel coding-task runs, stop task
    // previews and bump the task epoch so late results are discarded.
    app.state::<coding_task_commands::CodingTaskState>()
        .on_lock();
    // Stage 6: abort in-flight distillation/verification and forget used UI
    // event ids (the services already fail closed on the locked vault).
    app.state::<knowledge_commands::KnowledgeState>().on_lock();
    if !keep_model {
        embed_runtime::shutdown_embed_runtime();
        app.state::<llama::ModelManagerState>().suspend();
    }
    app.state::<harness_bridge::HarnessRunRegistry>().stop_before(close_epoch);
    app.state::<harness_bridge::PendingGrantRequests>()
        .deny_all();
    app.state::<desktop_process::DesktopProcessState>()
        .set_enabled(false);
    preview::emergency_stop(app);
    browser_dock::on_lock(app);
    if let Some(window) = app.get_webview_window("browser-workspace") {
        // Lock must not leave a visible detached page behind a cancellable close.
        let _ = window.hide();
        let _ = window.destroy();
    }
}

/// OS session-locked → vault lock (2026-11-05): identical teardown to the
/// manual lock (model stays resident — locking never offloads), plus the
/// `unoone-session-locked` event the UI needs to return to the unlock
/// screen, since nothing user-facing was clicked when this fires.
fn session_watch_lock(app: &tauri::AppHandle) {
    // Cancel even a still-locked Argon2/DPAPI unlock racing OS lock.
    // Synchronize through emergency_lock rather than trusting a stale mirror.
    stop_desktop_work(app, true);
    let startup = app.state::<startup::StartupCoordinator>();
    if startup.is_local() {
        startup.set_phase(startup::StartupPhase::WaitingForUnlock);
    }
    app.state::<recording::RecordingStateHolder>()
        .emergency_discard();
    let _ = app.emit("unoone-session-locked", ());
}

#[tauri::command]
/// Manual lock (Lock button, Ctrl+L, emergency lock): everything sensitive
/// closes — vault, agent runs, recording, host commands — and the loaded
/// model server STAYS RESIDENT (owner directive 2026-10-22: locking must
/// never offload; re-login resumes instantly. Offload happens only when the
/// app is closed completely). Pen-drive removal still tears the model down
/// separately (`cleanup_after_removal`) because the weights leave the
/// machine with the drive.
async fn lock_vault(app: tauri::AppHandle) -> Result<(), String> {
    // Retire immediately: the unlock screen may remount before teardown runs.
    LAUNCH_AUTO_UNLOCK.retire();
    // Invalidate queued unlocks before worker dispatch. emergency_lock
    // advances again at actual teardown to cancel intervening work.
    deploy::interrupt();
    app.state::<DesktopVaultState>()
        .lock_epoch
        .fetch_add(1, Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        stop_desktop_work(&app, true);
        let startup = app.state::<startup::StartupCoordinator>();
        if startup.is_local() {
            startup.set_phase(startup::StartupPhase::WaitingForUnlock);
        }
        app.state::<recording::RecordingStateHolder>()
            .emergency_discard();
    })
    .await
    .map_err(|_| "Vault lock worker failed".to_owned())
}

/// Auto (unattended) lock: identical to the manual lock since 2026-10-22 —
/// every lock closes vault/agent/recording/host commands and keeps the
/// loaded model server alive. 2026-10-12 context (superseded): this mode
/// existed because manual lock tore the model down; now all locks keep it
/// (offload only on app exit / drive removal). If the server dies on its own
/// while locked, the unlock screen and Model Manager expose the real
/// (not-loaded) state.
#[tauri::command]
async fn lock_vault_soft(app: tauri::AppHandle) -> Result<(), String> {
    lock_vault(app).await
}

#[tauri::command]
fn get_execution_status(
    state: tauri::State<'_, desktop_process::DesktopProcessState>,
) -> desktop_process::ExecutionStatus {
    state.status()
}

#[tauri::command]
async fn set_execution_permission(
    enabled: bool,
    state: tauri::State<'_, desktop_process::DesktopProcessState>,
    vault: tauri::State<'_, DesktopVaultState>,
) -> Result<desktop_process::ExecutionStatus, String> {
    // Keep the vault guard through permission admission, ordering it
    // against lock. The admission now runs on a blocking worker — no
    // vault-mutex acquisition on the UI thread (wedge cure 2026-11-13);
    // the order (check → enable → drop guard → audit) is preserved
    // verbatim.
    let proc_state = state.inner().clone();
    let vault_arc = vault.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let guard = vault_arc.lock().map_err(|_| "Vault lock failed")?;
        if enabled && guard.as_ref().is_none_or(|v| !v.is_unlocked()) {
            return Err("Unlock UnoOne before enabling host commands".to_owned());
        }
        proc_state.set_enabled(enabled);
        drop(guard);
        harness_bridge::audit_workspace_grant(
            &vault_arc,
            if enabled {
                "host_commands_enabled"
            } else {
                "host_commands_revoked"
            },
            "session-only; host filesystem and network access",
        );
        Ok(proc_state.status())
    })
    .await
    .map_err(|e| format!("Execution permission worker failed: {e}"))?
}

/// D7: Read a record from the unlocked vault. Returns the decrypted content as a string.
#[tauri::command]
async fn vault_read_record(
    record_id: String,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<String, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;

        if record_id == smartbridge_store::ID
            || record_id == unoone_personal_provider_adapters::store::RECORD_ID
        {
            return Err("Provider records are backend-only".into());
        }
        let (_record, plaintext) = vault
            .read_record(&record_id)
            .map_err(|e| format!("Read failed: {}", e))?;

        String::from_utf8(plaintext)
            .map_err(|e| format!("Record content is not valid UTF-8: {}", e))
    })
    .await
    .map_err(|e| format!("Vault read worker failed: {e}"))?
}
// Issued before generation, never recovered from a path or conversation id.
#[tauri::command]
fn chat_save_token(window: tauri::WebviewWindow) -> Result<String, String> {
    require_main(&window)?;
    semantic_memory::active_pass()
        .map(|pass| pass.chat_save_token.clone())
        .ok_or_else(|| "Vault is not unlocked".to_owned())
}

/// Persist one chat turn as vault MESSAGE records so the next session
/// recalls it via recall_chat_memory. Requires an unlocked vault. The write
/// plus the fire-and-forget semantic embed spawn run on a blocking worker
/// (wedge cure 2026-11-13); the worker wake stays non-blocking.
#[tauri::command]
async fn save_chat_turn(
    window: tauri::WebviewWindow,
    save_token: String,
    session_id: String,
    user_message: String,
    assistant_message: String,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<String, String> {
    require_main(&window)?;
    // Receipts are verdicts, not answers (archive-cure 2026-11-20): a
    // fail-closed plan-gate receipt is never persisted as conversation
    // memory — saving one arms the semantic-recall playback loop in which
    // the model replays its own rejection receipts on the next near-identical
    // request (live-caught as the plan-alexandr-002 loop). The receipt still
    // shows in the live thread; only the memory plane skips it.
    if crate::learning_skills::runtime09::reserved(&user_message) {
        return Ok("<private-command-not-archived>".into());
    }
    if chat_memory::is_receipt_output(&assistant_message) {
        return Ok("<receipt-not-archived>".to_owned());
    }
    let vault_arc = state.vault.clone();
    // A queued save must not follow a later unlock, even at the same path.
    let pass = crate::semantic_memory::active_pass().ok_or("Vault is not unlocked")?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        if pass.chat_save_token != save_token || !pass.valid(vault) {
            return Err("Vault session expired".to_owned());
        }
        let turn = chat_memory::ChatTurn::new(&session_id, &user_message, &assistant_message);
        let record_id = chat_memory::save_chat_turn_to_vault(vault, &turn)?;
        // Bind the authenticated revision while we still own the original
        // save guard. Neither service startup nor HTTP runs under this guard.
        pass.schedule_turn(vault, vault_arc.clone(), record_id.clone());
        Ok(record_id)
    })
    .await
    .map_err(|e| format!("Chat save worker failed: {}", e))?
}
/// Recall the most recent persisted chat turns, oldest first, so a new
/// session starts with conversation continuity. Requires an unlocked
/// vault (content is encrypted); returns [] when nothing is stored.
///
/// Runs the vault scan/decrypt work on a blocking worker, NOT the main
/// thread: this command is part of the boot burst and the recall wedged
/// the pump behind the shared vault mutex while the assistant/semantic
/// workers held it for their own scans (wedge snapshot 2026-11-13,
/// boot 6: NtWaitForAlertByThreadId <- Mutex::lock_contended <-
/// recall_chat_memory; boots 1/3 in assistant_list_items, boot 8 in the
/// scan itself; a later post-cure onset caught chat_list_threads the same
/// way, which drove the systemic conversion). Off-thread the pump keeps
/// pumping through the burst.
#[tauri::command]
async fn recall_chat_memory(
    limit: Option<u32>,
    browse: Option<chat_memory::BrowseChats>,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let limit = limit.unwrap_or(30) as usize;
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
        if let Some(page) = browse {
            return Ok(chat_memory::browse_chats(&vault_root, vault, page, limit));
        }
        let turns = chat_memory::recall_chat_turns(&vault_root, vault, limit);
        crate::boot_trace::mark_detail(
            "chat memory: recall",
            &format!("{} turn(s) restored", turns.len()),
        );
        Ok(serde_json::json!({
            "turns": turns,
        }))
    })
    .await
    .map_err(|e| format!("Recall worker failed: {}", e))?
}

/// Semantic recall over the encrypted turn-embedding lane: the top-k chat
/// turns by cosine similarity to the query, plus the honest service state.
/// Requires an unlocked vault. Returns `service_up: false` (hits: []) when
/// the resident embed service is unavailable — the caller's lexical path is
/// the fallback, never an error.
#[tauri::command]
async fn recall_semantic_turns(
    window: tauri::WebviewWindow,
    query: String,
    k: Option<u32>,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // Keep the exact authority which accepted the query, not only its path:
    // a lock/reopen of the same Vault also invalidates an outstanding call.
    let pass = semantic_memory::active_pass().ok_or("No active recall session")?;
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let k = (k.unwrap_or(6) as usize).clamp(1, 8);
    // The embed service is the ONLY dependency that may be absent; its
    // absence is reported, not thrown. Spawn/self-heal is a side effect of
    // recall (a save-path embed may have started it milliseconds ago).
    tauri::async_runtime::spawn_blocking(move || {
        {
            let guard = vault.lock().map_err(|_| "Vault unavailable")?;
            let open = guard.as_ref().ok_or("Vault locked")?;
            if !pass.valid(open) || open.vault_root() != vault_root.as_path() {
                return Err("Recall session changed".to_owned());
            }
        }
        let fallback = || {
            serde_json::json!({
                "turns": [], "service_up": false, "hits_above_threshold": 0,
            })
        };
        // Never wait for a hash, process launch or cold model on a send.
        let Some(port) = embed_runtime::peek_embed_service() else {
            pass.request_warm(std::time::Duration::ZERO);
            return Ok(fallback());
        };
        if !pass.current() {
            return Err("Recall session changed".to_owned());
        }
        let client = crate::embed_client::EmbedClient::new(port);
        let query_text = crate::embed_client::embed_query_text(&query);
        let Ok(vectors) =
            client.embed_with_timeout(&[query_text], std::time::Duration::from_millis(1200))
        else {
            return Ok(fallback());
        };
        let Some(query_vector) = vectors.first() else {
            return Ok(fallback());
        };
        let hits = pass
            .rank(&vault, query_vector, k, 0.30)
            .ok_or("Recall session changed")?;
        let vault_opt = vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
        if !pass.valid(vault) {
            return Err("Recall session changed".to_owned());
        }
        // Resolve each hit to its full chat turn (content + the turn's own
        // timestamp), skipping turns whose record no longer resolves.
        let mut turns = Vec::new();
        for (version, hit) in hits {
            if !pass.current() {
                return Err("Recall session changed".to_owned());
            }
            if !semantic_memory::winner_valid(vault, &version, &hit, query_vector) {
                continue;
            }
            let Ok((record, plaintext)) = vault.read_record(&hit.turn_record_id) else {
                continue;
            };
            if record.tombstone {
                continue;
            }
            let Ok(turn) = serde_json::from_slice::<chat_memory::ChatTurn>(&plaintext) else {
                continue;
            };
            // Receipts are verdicts, not answers: a receipt turn riding the
            // semantic block replays the gate's own failure into the next
            // run's context (the 2026-11-20 playback loop). Legacy polluted
            // records stay in the vault but never surface here.
            if chat_memory::is_receipt_output(&turn.assistant_message) {
                continue;
            }
            turns.push(serde_json::json!({
                "turn": turn,
                "score": hit.score.clone(),
            }));
        }
        if !pass.valid(vault) {
            return Err("Recall session changed".to_owned());
        }
        drop(vault_opt);
        crate::boot_trace::mark_detail(
            "semantic recall",
            &format!("{} hit(s) above threshold", turns.len()),
        );
        if !pass.current() {
            return Err("Recall session changed".to_owned());
        }
        Ok(serde_json::json!({
            "turns": turns,
            "service_up": true,
            "hits_above_threshold": turns.len(),
        }))
    })
    .await
    .map_err(|e| format!("Semantic recall worker failed: {}", e))?
}
/// List the persisted chat threads, most-recent-turn first. The sidebar
/// renders these under Chat; threads materialize on the first persisted
/// turn, so a brand-new vault lists []. Requires an unlocked vault.
///
/// Runs the thread scan on a blocking worker, NOT the main thread: this
/// is a boot-burst command (App.tsx list load) and it wedged the pump
/// behind the shared vault mutex exactly like recall_chat_memory -
/// decoded from a live post-cure onset snapshot 2026-11-13
/// (Mutex::lock_contended <- chat_list_threads <- Tauri IPC dispatch),
/// which triggered the systemic off-thread conversion.
#[tauri::command]
async fn chat_list_threads(
    limit: Option<u32>,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let limit = limit.unwrap_or(50) as usize;
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
        let threads = chat_memory::list_chat_threads(&vault_root, vault, limit);
        Ok(serde_json::json!({ "threads": threads }))
    })
    .await
    .map_err(|e| format!("Chat threads worker failed: {}", e))?
}
/// List the authorized learning sources (Teach UnoOne Phase 1, N1).
/// Read-only, no gate - like knowledge_status / chat_list_threads.
/// Locked vault -> {"sources": []} (honest empty, not an error). The
/// vault scan runs on a blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_source_list(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "sources": [] }));
        };
        let sources = learning_sources::load_learning_sources_from_vault(&vault_root, vault);
        Ok(serde_json::json!({ "sources": sources }))
    })
    .await
    .map_err(|e| format!("Learning sources worker failed: {e}"))?
}
/// Create or update one authorized learning source (Teach Phase 1, N2).
/// Training eligibility is preserved from any prior record - flipping it
/// is the consent command's job. The vault write runs on a blocking
/// worker (wedge cure 2026-11-13).
// Flat named args are the invoke contract here; a params struct would only
// re-wrap the same owner-visible fields.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn learning_source_upsert(
    source_id: String,
    label: String,
    root: String,
    workspace: String,
    include_in_retrieval: Option<bool>,
    created_at: Option<String>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        // Preserve training eligibility from any existing record unless it is
        // being newly created — flipping it is the consent command's job.
        let prior = learning_sources::load_learning_sources_from_vault(&vault_root, vault_mut)
            .into_iter()
            .find(|s| s.source_id == source_id.trim().to_lowercase());
        let mut src = learning_sources::learning_source_new(&source_id, &label, &root, &workspace)?;
        if let Some(include) = include_in_retrieval {
            src.include_in_retrieval = include;
        }
        if let Some(prior) = prior {
            src.training_eligible = prior.training_eligible;
            src.created_at = prior.created_at;
            if let Some(created) = created_at.filter(|c| !c.trim().is_empty()) {
                src.created_at = created;
            }
        }
        learning_sources::upsert_learning_source_to_vault(vault_mut, &vault_root, &src)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_source_upsert", "task_id": null }),
        );
        Ok(serde_json::json!({ "saved": true, "source": src }))
    })
    .await
    .map_err(|e| format!("Learning sources worker failed: {e}"))?
}
/// Remove one authorized learning source by id (Teach Phase 1, N3).
/// Returns the removed count; the tombstone write runs on a blocking
/// worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_source_remove(
    source_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
            let mut vault_opt = vault_arc.lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        // Full revocation (2026-11-14): tombstone the source records AND
        // cascade-remove that source's staged inbox rows — a superseded
        // attempt's rows must not keep blocking honest re-staging through
        // the byte-duplicate pool.
        let (removed, inbox_removed) =
            learning_sources::revoke_learning_source_from_vault(vault_mut, &vault_root, &source_id)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_source_remove", "task_id": null }),
        );
        Ok(serde_json::json!({ "removed": removed, "inbox_removed": inbox_removed, "source_id": source_id }))
    })
    .await
    .map_err(|e| format!("Learning sources worker failed: {e}"))?
}
/// Authorize one learning source for local training (Teach Phase 1, N5):
/// loads the source, marks it eligible via the recorded consent, and
/// re-persists. The vault write runs on a blocking worker (wedge cure
/// 2026-11-13).
#[tauri::command]
async fn learning_source_authorize_training(
    source_id: String,
    authorize: bool,
    consent_sentence: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
            if consent_sentence != TRAINING_CONSENT_SENTENCE {
            return Err("Training consent was not acknowledged (the exact consent sentence is required)".into());
        }
        let mut vault_opt = vault_arc.lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let mut src = learning_sources::load_learning_sources_from_vault(&vault_root, vault_mut)
            .into_iter()
            .find(|s| s.source_id == source_id)
            .ok_or("Unknown learning source")?;
        src.training_eligible = authorize;
        src.updated_at = learning_sources::now_iso();
        learning_sources::upsert_learning_source_to_vault(vault_mut, &vault_root, &src)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_source_authorize_training", "task_id": null }),
        );
        Ok(serde_json::json!({ "source_id": src.source_id, "training_eligible": src.training_eligible }))
    })
    .await
    .map_err(|e| format!("Learning sources worker failed: {e}"))?
}
/// Stage one learning-inbox item into the vault (Teach Phase 2, W2),
/// optionally with its settled embedding. The embedding HTTP call and the
/// vault write run on a blocking worker (wedge cure 2026-11-13).
// Flat named args are the invoke contract here; a params struct would only
// re-wrap the same owner-visible fields.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn learning_inbox_stage(
    source_id: String,
    label: String,
    text: String,
    license: Option<String>,
    topics: Option<Vec<String>>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let item = learning_inbox::learning_inbox_item_new(
            &source_id,
            &label,
            &text,
            license
                .as_deref()
                .unwrap_or("private (owner material, not redistributed)"),
            topics.unwrap_or_default(),
        )?;
        // The near-duplicate scan runs only when the embed leaf is ALREADY
        // serving; staging never boots a model by itself.
        let outcome = match embed_runtime::peek_embed_service() {
            Some(port) => {
                let client = embed_client::EmbedClient::new(port);
                let embed = move |t: &str| {
                    client
                        .embed_texts(&[t.to_string()])
                        .ok()
                        .and_then(|mut v| v.pop())
                };
                learning_inbox::stage_learning_inbox_to_vault(
                    vault_mut,
                    &vault_root,
                    &item,
                    Some(&embed),
                )?
            }
            None => {
                learning_inbox::stage_learning_inbox_to_vault(vault_mut, &vault_root, &item, None)?
            }
        };
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_inbox_stage", "task_id": null }),
        );
        Ok(serde_json::json!({ "item": outcome.item }))
    })
    .await
    .map_err(|e| format!("Learning inbox worker failed: {e}"))?
}
/// List the staged learning-inbox items (read-only, locked vault ->
/// honest empty list). The vault scan runs on a blocking worker (wedge
/// cure 2026-11-13).
#[tauri::command]
async fn learning_inbox_list(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "items": [] }));
        };
        let items = learning_inbox::load_learning_inbox_from_vault(&vault_root, vault);
        Ok(serde_json::json!({ "items": items }))
    })
    .await
    .map_err(|e| format!("Learning inbox worker failed: {e}"))?
}
/// Remove one staged learning-inbox item by id. The tombstone write runs
/// on a blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_inbox_remove(
    item_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let removed = learning_inbox::remove_learning_inbox_item_from_vault(
            vault_mut,
            &vault_root,
            &item_id,
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_inbox_remove", "task_id": null }),
        );
        Ok(serde_json::json!({ "removed": removed }))
    })
    .await
    .map_err(|e| format!("Learning inbox worker failed: {e}"))?
}
// ===========================================================================
// P2 Personalization core (Sidecar Roadmap 2026-11-13): owner profile
// facts, owner style snapshot, knowledge mirror export/import. Every store
// lives in ONE encrypted vault record (kind-tagged payload — see
// personalization.rs); every vault touch runs on a blocking worker (wedge
// invariant); every mutation is owner-initiated from the panel and bounded
// by the module caps.
// ===========================================================================

/// P2 — read the owner profile facts store (locked vault -> honest empty).
#[tauri::command]
async fn personalization_facts_list(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "record_id": null, "facts": [] }));
        };
        let (record_id, record) = personalization::load_facts(&vault_root, vault)?;
        Ok(serde_json::json!({ "record_id": record_id, "facts": record.facts }))
    })
    .await
    .map_err(|e| format!("Personalization worker failed: {e}"))?
}

/// P2 — add one owner-confirmed fact (or edit one by id). New facts are
/// created `confirmed_by: "owner"` BY CONSTRUCTION: nothing reaches this
/// store except the owner's own panel action.
#[tauri::command]
async fn personalization_fact_upsert(
    fact_id: Option<String>,
    text: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("A fact cannot be empty (delete instead)".into());
        }
        if trimmed.len() > personalization::MAX_FACT_TEXT_UTF8 {
            return Err(format!(
                "A fact stays under {} bytes (this text belongs in knowledge, not the profile)",
                personalization::MAX_FACT_TEXT_UTF8
            ));
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let (record_id, mut store) = personalization::load_facts(&vault_root, vault)?;
        match fact_id
            .map(|f| f.trim().to_string())
            .filter(|f| !f.is_empty())
        {
            Some(fact_id) => {
                let fact = store
                    .facts
                    .iter_mut()
                    .find(|f| f.fact_id == fact_id)
                    .ok_or_else(|| format!("Fact {fact_id} is not in the store"))?;
                fact.text = personalization::clip_fact(trimmed);
                fact.updated_at = now;
            }
            None => {
                if store.facts.len() >= personalization::MAX_FACTS {
                    return Err(format!(
                        "The facts store holds at most {} facts; delete or merge one first",
                        personalization::MAX_FACTS
                    ));
                }
                store.facts.push(personalization::ProfileFact {
                    fact_id: uuid::Uuid::new_v4().simple().to_string(),
                    text: personalization::clip_fact(trimmed),
                    confirmed_by: "owner".to_string(),
                    confirmed_at: now.clone(),
                    updated_at: now,
                });
            }
        }
        personalization::save_facts(vault, record_id.clone(), &store)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "personalization_fact_upsert", "task_id": null }),
        );
        Ok(serde_json::json!({ "record_id": record_id, "facts": store.facts }))
    })
    .await
    .map_err(|e| format!("Personalization worker failed: {e}"))?
}

/// P2 — delete one confirmed fact by id.
#[tauri::command]
async fn personalization_fact_delete(
    fact_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let (record_id, mut store) = personalization::load_facts(&vault_root, vault)?;
        let before = store.facts.len();
        store.facts.retain(|f| f.fact_id != fact_id.trim());
        if store.facts.len() == before {
            return Err(format!("Fact {} is not in the store", fact_id.trim()));
        }
        personalization::save_facts(vault, record_id.clone(), &store)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "personalization_fact_delete", "task_id": null }),
        );
        Ok(serde_json::json!({ "record_id": record_id, "facts": store.facts }))
    })
    .await
    .map_err(|e| format!("Personalization worker failed: {e}"))?
}

/// P2 — read the owner style snapshot (may honestly be null).
#[tauri::command]
async fn personalization_style_get(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!(  { "record_id": null, "snapshot": null }));
        };
        let (record_id, snapshot) = personalization::load_style(&vault_root, vault)?;
        Ok(serde_json::json!({ "record_id": record_id, "snapshot": snapshot }))
    })
    .await
    .map_err(|e| format!("Personalization worker failed: {e}"))?
}

/// P2 — one-time capture of the owner's own sent turns as style samples.
/// A second capture without `overwrite: true` honestly declines and hands
/// back the existing snapshot; capture never pads or invents material.
#[tauri::command]
async fn personalization_style_capture(
    overwrite: Option<bool>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let (record_id, existing) = personalization::load_style(&vault_root, vault)?;
        if existing.is_some() && !overwrite.unwrap_or(false) {
            return Ok(serde_json::json!({
                "captured": false,
                "reason": "a snapshot already exists — pass overwrite to replace it",
                "record_id": record_id,
                "snapshot": existing,
            }));
        }
        let samples = personalization::capture_style_samples(&vault_root, vault);
        if samples.is_empty() {
            return Ok(serde_json::json!({
                "captured": false,
                "reason": "no usable style samples yet (your recent sent turns are the only source)",
                "record_id": record_id,
                "snapshot": existing,
            }));
        }
        let snapshot = personalization::StyleSnapshotRecord {
            created_at: chrono::Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            samples,
            ..Default::default()
        };
        personalization::save_style(vault, record_id.clone(), &snapshot)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "personalization_style_capture", "task_id": null }),
        );
        Ok(serde_json::json!({
            "captured": true,
            "samples": snapshot.samples.len(),
            "record_id": record_id,
            "snapshot": snapshot,
        }))
    })
    .await
    .map_err(|e| format!("Personalization worker failed: {e}"))?
}

/// P2 — edit one captured style sample in place (marks it `edited`).
#[tauri::command]
async fn personalization_style_sample_edit(
    sample_id: String,
    text: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("Use delete to remove a sample; a sample cannot be empty".into());
        }
        let (record_id, Some(mut snapshot)) = personalization::load_style(&vault_root, vault)?
        else {
            return Err("No style snapshot exists yet — capture one first".into());
        };
        let sample = snapshot
            .samples
            .iter_mut()
            .find(|s| s.sample_id == sample_id.trim())
            .ok_or_else(|| format!("Sample {} is not in the snapshot", sample_id.trim()))?;
        sample.text = assistant::redact_key_shapes(&assistant::clip(
            trimmed,
            personalization::STYLE_SAMPLE_CLIP,
        ));
        sample.edited = true;
        personalization::save_style(vault, record_id.clone(), &snapshot)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "personalization_style_sample_edit", "task_id": null }),
        );
        Ok(serde_json::json!({ "record_id": record_id, "snapshot": snapshot }))
    })
    .await
    .map_err(|e| format!("Personalization worker failed: {e}"))?
}

/// P2 — delete one captured style sample.
#[tauri::command]
async fn personalization_style_sample_delete(
    sample_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let (record_id, Some(mut snapshot)) = personalization::load_style(&vault_root, vault)?
        else {
            return Err("No style snapshot exists yet — capture one first".into());
        };
        let before = snapshot.samples.len();
        snapshot.samples.retain(|s| s.sample_id != sample_id.trim());
        if snapshot.samples.len() == before {
            return Err(format!("Sample {} is not in the snapshot", sample_id.trim()));
        }
        personalization::save_style(vault, record_id.clone(), &snapshot)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "personalization_style_sample_delete", "task_id": null }),
        );
        Ok(serde_json::json!({ "record_id": record_id, "snapshot": snapshot }))
    })
    .await
    .map_err(|e| format!("Personalization worker failed: {e}"))?
}

/// A readable-folder path check: is `child` the vault itself, or inside it?
/// The mirror is a READABLE export of encrypted knowledge — it must never
/// land inside the encrypted vault folder.
fn path_is_within(child: &std::path::Path, dir: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| -> String {
        p.to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase()
            .trim_start_matches("\\\\?\\")
            .trim_start_matches("\\\\.\\")
            .trim_end_matches('\\')
            .to_string()
    };
    let d = norm(dir);
    let c = norm(child);
    c == d || c.starts_with(&format!("{d}\\"))
}

fn mirror_body_text(
    service: &pai_harness_adapter::knowledge_service::KnowledgeService,
    detail: &pai_harness_adapter::knowledge_service::KnowledgeDetailView,
) -> String {
    use pai_harness_adapter::knowledge_service::KnowledgeBody as KB;
    match &detail.body {
        KB::Evidence { content, .. } => content.clone(),
        KB::Candidate { statement, .. } => statement.clone(),
        KB::VerifiedPattern { statement, .. } => statement.clone(),
        // The procedure points at its verified pattern — mirror that
        // pattern's own statement so the file is readable on its own.
        KB::ApprovedProcedure { pattern, .. } => (|| {
            let pattern_detail = service
                .detail(&pattern.logical_id, Some(pattern.revision))
                .ok()?;
            if let KB::VerifiedPattern { statement, .. } = &pattern_detail.body {
                return Some(format!(
                    "{}\n\n(approved procedure — pattern {} r{})",
                    statement, pattern.logical_id, pattern.revision
                ));
            }
            None
        })()
        .unwrap_or_else(|| {
            format!(
                "approved procedure — see pattern {} r{}",
                pattern.logical_id, pattern.revision
            )
        }),
        KB::Invalidation { reason, .. } => reason.clone(),
    }
}

/// P2 — export the ACTIVE knowledge items as a readable folder (one
/// markdown file per item + a sha256 manifest). The encrypted vault stays
/// canonical; a target inside the vault is refused, and a non-empty target
/// gets an honest sub-folder instead of mixing with foreign files.
#[tauri::command]
async fn knowledge_mirror_export(
    target_dir: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let service = app.state::<knowledge_commands::KnowledgeState>().service();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        // NOTE: the knowledge service takes the vault mutex itself (its
        // internal store lock) — this closure must not hold the same lock.
        let target_path = std::path::PathBuf::from(target_dir.trim());
        if target_dir.trim().is_empty() {
            return Err("Choose a folder for the knowledge mirror".into());
        }
        for ancestor in target_path.ancestors() {
            if path_is_within(ancestor, &vault_root) {
                return Err(
                    "The mirror must not be written inside the vault folder (the vault stays the encrypted canonical store)"
                        .into(),
                );
            }
        }
        let mut dir = target_path.clone();
        if dir.exists() {
            let has_content = std::fs::read_dir(&dir)
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false);
            if has_content {
                // Do not mix with foreign files — an honest sub-folder wins.
                dir = dir.join(format!(
                    "unoone-knowledge-mirror-{}",
                    chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
                ));
            }
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Mirror folder create failed: {e}"))?;

        // Page the ACTIVE knowledge items (bounded to the module cap).
        let mut files: Vec<personalization::MirrorFile> = Vec::new();
        let mut offset = 0usize;
        const PAGE: usize = 100;
        let mut stopped_reason = String::new();
        loop {
            let view = service
                .list(pai_harness_adapter::knowledge_service::KnowledgeListFilter {
                    kinds: vec![],
                    state: pai_harness_adapter::knowledge_service::ListState::Active,
                    offset,
                    limit: PAGE,
                })
                .map_err(|e| format!("Knowledge read failed: {e}"))?;
            let total = view.total;
            for hit in &view.items {
                if files.len() >= personalization::MIRROR_MAX_FILES {
                    stopped_reason =
                        format!("mirror export stopped at the {}-item cap", personalization::MIRROR_MAX_FILES);
                    break;
                }
                let detail = service
                    .detail(&hit.reference.logical_id, None)
                    .map_err(|e| format!("Knowledge detail read failed: {e}"))?;
                let body = mirror_body_text(&service, &detail);
                let title = crate::assistant::clip(hit.title.replace(['\n', '\r'], " ").trim(), 120);
                let kind = format!("{:?}", hit.kind);
                let markdown = format!(
                    "# {title}\n\n- kind: {kind}\n- reference: {} r{}\n- active at export: {}\n- exported: {}\n\n{}\n",
                    hit.reference.logical_id,
                    hit.reference.revision,
                    hit.active,
                    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    body,
                );
                let truncated = unoone_text::truncate_bytes_with_notice(
                    &markdown,
                    personalization::MIRROR_FILE_CAP,
                );
                let bytes = truncated.as_bytes();
                let name = personalization::mirror_file_name(files.len(), &hit.title);
                std::fs::write(dir.join(&name), bytes)
                    .map_err(|e| format!("Mirror file write failed: {e}"))?;
                files.push(personalization::MirrorFile {
                    file: name,
                    sha256: personalization::sha256_hex(bytes),
                });
            }
            offset += view.items.len();
            if files.len() >= personalization::MIRROR_MAX_FILES
                || view.items.is_empty()
                || offset >= total
            {
                break;
            }
        }
        let manifest = personalization::make_manifest(files);
        let manifest_bytes = serde_json::to_vec(&manifest)
            .map_err(|e| format!("Mirror manifest encode failed: {e}"))?;
        std::fs::write(dir.join(personalization::MIRROR_MANIFEST), manifest_bytes)
            .map_err(|e| format!("Mirror manifest write failed: {e}"))?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "knowledge_mirror_export", "task_id": null }),
        );
        Ok(serde_json::json!({
            "exported": manifest.files.len(),
            "dir": dir.display().to_string(),
            "manifest": personalization::MIRROR_MANIFEST,
            "stopped_reason": stopped_reason,
        }))
    })
    .await
    .map_err(|e| format!("Knowledge mirror worker failed: {e}"))?
}

/// P2 — merge-back import: verify the mirror folder byte-for-byte against
/// its sha256 manifest, register a dedicated mirror-back source, and stage
/// every verified file through the learning inbox (the same owner-review
/// lane as any other material — import never auto-approves anything).
#[tauri::command]
async fn knowledge_mirror_import(
    dir: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let dir_path = std::path::PathBuf::from(dir.trim());
        if dir.trim().is_empty() {
            return Err("Point the import at the mirror folder (the one holding UNOONE_KNOWLEDGE_MIRROR.manifest.json)".into());
        }
        let verified = personalization::verify_mirror_dir(&dir_path)?;
        if verified.is_empty() {
            return Err("The mirror manifest lists no files — nothing to import".into());
        }
        // A dedicated, content-hashed source id: the same mirror re-imports
        // into the same source (per-file dedupe keeps it idempotent), and a
        // DIFFERENT mirror content gets its own source.
        let mut hash_input = String::new();
        for (file, text) in &verified {
            hash_input.push_str(file);
            hash_input.push('\u{1f}');
            hash_input.push_str(text);
            hash_input.push('\u{1e}');
        }
        let content_hash = personalization::sha256_hex(hash_input.as_bytes());
        let source_id = format!(
            "{}{}",
            personalization::MIRROR_SOURCE_PREFIX,
            &content_hash[..12.min(content_hash.len())]
        );
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        // Retrieval stays ENABLED on this source: staging requires a
        // retrieval-enabled source, and the material IS the owner's own
        // export. Training eligibility stays false (separate consent axis,
        // never implicitly granted). The owner can re-exclude the source in
        // Sources at any time.
        let src = learning_sources::learning_source_new(
            &source_id,
            &assistant::clip(
                &format!("Knowledge mirror import ({})", vault_root.display()),
                128,
            ),
            &dir_path.display().to_string(),
            learning_sources::WORKSPACE_PERSONAL,
        )?;
        learning_sources::upsert_learning_source_to_vault(vault, &vault_root, &src)?;

        let mut imported = 0usize;
        let mut duplicates = 0usize;
        let mut refused: Vec<String> = Vec::new();
        for (file, text) in &verified {
            let item = learning_inbox::learning_inbox_item_new(
                &source_id,
                &assistant::clip(file, 128),
                text,
                "private (owner material, not redistributed)",
                vec!["knowledge-mirror".to_string()],
            )
            .map_err(|e| format!("Mirror file {file} staging failed: {e}"))?;
            match learning_inbox::stage_learning_inbox_to_vault(vault, &vault_root, &item, None) {
                Ok(_) => imported += 1,
                Err(e) if e.contains("Duplicate") => duplicates += 1,
                Err(e) => refused.push(format!("{file}: {e}")),
            }
        }
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "knowledge_mirror_import", "task_id": null }),
        );
        Ok(serde_json::json!({
            "imported": imported,
            "duplicates": duplicates,
            "refused": refused,
            "files": verified.len(),
            "source_id": source_id,
        }))
    })
    .await
    .map_err(|e| format!("Knowledge mirror worker failed: {e}"))?
}
/// P3 Proactive completion (roadmap 2026-11-13): parked outcome-ledger
/// goals extended into plan cards the owner approves ONCE. Execution rides
/// the EXISTING gated harness lane; this module never runs anything.
///
/// plan_candidates — read: the parked ledger entries plus the live plan
/// cards (so the UI can mark entries that already hold a plan) and the
/// REAL access surface a prepared plan would run with (agent_workspace_info
/// is the same snapshot the Settings UI shows; lanes are never invented).
#[tauri::command]
async fn plan_candidates(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let plan_entries = match crate::harness_bridge::agent_workspace_info() {
        Ok(info) => serde_json::json!({
            "effective_root": info.effective_root,
            "user_granted": info.user_granted,
            "default_root": info.default_root,
            "folders": info.folders.iter().map(|f| f.root.clone()).collect::<Vec<_>>(),
        }),
        Err(e) => serde_json::json!({ "error": crate::assistant::clip(&e, 200) }),
    };
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_mut() else {
            return Ok(
                serde_json::json!({ "entries": [], "plans": [], "workspace": plan_entries }),
            );
        };
        let entries = crate::outcome_ledger::active_entries(vault);
        let plans = crate::plan_cards::load_plans(&vault_root, vault);
        Ok(serde_json::json!({
            "entries": entries,
            "plans": plans,
            "workspace": plan_entries,
        }))
    })
    .await
    .map_err(|e| format!("Plan worker failed: {e}"))?
}

/// P3 — prepare a plan card from a parked ledger entry. PREPARE ONLY: no
/// run, no model touch — the card carries the exact resume message, the
/// real lanes, and the prepared receipt. Nothing executes without the
/// approval click later.
#[tauri::command]
async fn plan_prepare(
    entry_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let workspace = crate::harness_bridge::agent_workspace_info().ok();
    let plan_entry_id = entry_id.clone();
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let entry = crate::outcome_ledger::active_entries(vault)
            .into_iter()
            .find(|e| e.id == plan_entry_id)
            .ok_or_else(|| {
                format!(
                    "Parked entry {} is not active any more (it may already be resolved)",
                    plan_entry_id
                )
            })?;
        let lanes = crate::plan_cards::plan_lanes(
            workspace.as_ref().and_then(|w| w.user_granted.as_deref()),
            &workspace
                .as_ref()
                .map(|w| {
                    w.folders
                        .iter()
                        .filter(|f| f.exists)
                        .map(|f| f.root.clone())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        );
        let card = crate::plan_cards::prepare_from_entry(&vault_root, vault, &entry, lanes)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "plan_prepare", "task_id": null }),
        );
        Ok(serde_json::json!({ "plan": card }))
    })
    .await
    .map_err(|e| format!("Plan worker failed: {e}"))?
}

/// P3 — read: the plan cards (newest first).
#[tauri::command]
async fn plan_list(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "plans": [] }));
        };
        let plans = crate::plan_cards::load_plans(&vault_root, vault);
        Ok(serde_json::json!({ "plans": plans }))
    })
    .await
    .map_err(|e| format!("Plan worker failed: {e}"))?
}

/// P3 — append one receipt to a plan through the enforced state machine.
/// The FE records approved (approval click), executed (run start), and the
/// terminal receipt when the harness lane finishes — the terminal
/// completed receipt is the ledger's own clean-finish resolution echoed
/// into the card, never invented here.
#[tauri::command]
async fn plan_record(
    plan_id: String,
    event: String,
    detail: Option<String>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let card = crate::plan_cards::record_event(
            &vault_root,
            vault,
            plan_id.trim(),
            event.trim(),
            detail.as_deref().unwrap_or(""),
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "plan_record", "task_id": null }),
        );
        Ok(serde_json::json!({ "plan": card }))
    })
    .await
    .map_err(|e| format!("Plan worker failed: {e}"))?
}

/// Stage-5 — open owner-approval windows (FE rehydration after a reload).
/// Read-only over the in-memory pending state; a locked vault shows nothing.
#[tauri::command]
async fn plan_approval_pending() -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "pending": crate::plan_approval::pending_views(),
    }))
}

/// Stage-5 — the explicit owner decision for one pending canonical plan.
/// The decision is verified against the run's OWN pending state (digest
/// equality, one live window per conversation), recorded in the vault and
/// on the mirror plan card, and only then releases the held run. A standing
/// full-access grant is never consulted here — only this owner action is.
#[tauri::command]
async fn plan_approval_decide(
    conversation_id: String,
    plan_digest: String,
    approved: bool,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        // decide_for_conversation takes its own short vault locks (digest
        // verify → record write → release); the outer vault mutex is never
        // held across it, so the held run can never deadlock on the state
        // the owner's click is writing.
        let view = crate::plan_approval::decide_for_conversation(
            conversation_id.trim(),
            &plan_digest,
            approved,
            &vault_arc,
            &vault_root,
        )?;
        let _ = app.emit(
            "plan-approval-decided",
            serde_json::json!({
                "conversation_id": conversation_id.trim(),
                "plan_digest": plan_digest.trim(),
                "approved": approved,
            }),
        );
        Ok(serde_json::json!({ "decided": true, "approved": approved, "view": view }))
    })
    .await
    .map_err(|e| format!("Plan approval worker failed: {e}"))?
}
/// Capture one learning correction (original -> corrected text) into the
/// vault with its workspace scope. The vault write runs on a blocking
/// worker (wedge cure 2026-11-13).
// Flat named args are the invoke contract here; a params struct would only
// re-wrap the same owner-visible fields.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
async fn learning_correction_capture(
    original_text: String,
    corrected_text: String,
    declared_type: String,
    conversation_id: Option<String>,
    turn_ref: Option<String>,
    workspace: Option<String>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let item = learning_corrections::learning_correction_new(
            &original_text,
            &corrected_text,
            &declared_type,
            conversation_id,
            turn_ref,
            workspace
                .as_deref()
                .unwrap_or(learning_corrections::WORKSPACE_PERSONAL),
        )?;
        let captured = learning_corrections::capture_learning_correction_to_vault(
            vault_mut,
            &vault_root,
            &item,
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_correction_capture", "task_id": null }),
        );
        Ok(serde_json::json!({ "correction": captured }))
    })
    .await
    .map_err(|e| format!("Learning corrections worker failed: {e}"))?
}
/// List captured learning corrections (read-only, locked vault ->
/// honest empty). The vault scan runs on a blocking worker (wedge cure
/// 2026-11-13).
#[tauri::command]
async fn learning_correction_list(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "corrections": [] }));
        };
        let corrections =
            learning_corrections::load_learning_corrections_from_vault(&vault_root, vault);
        Ok(serde_json::json!({ "corrections": corrections }))
    })
    .await
    .map_err(|e| format!("Learning corrections worker failed: {e}"))?
}
/// Approved-correction examples for the assistant prompt ladder
/// (read-only). The vault scan runs on a blocking worker (wedge cure
/// 2026-11-13).
#[tauri::command]
async fn learning_correction_examples(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "examples": [] }));
        };
        let examples = learning_corrections::approved_examples(&vault_root, vault);
        Ok(serde_json::json!({ "examples": examples }))
    })
    .await
    .map_err(|e| format!("Learning corrections worker failed: {e}"))?
}
/// Remove one learning correction by id. The tombstone write runs on a
/// blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_correction_remove(
    correction_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let removed = learning_corrections::remove_learning_correction_from_vault(
            vault_mut,
            &vault_root,
            &correction_id,
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_correction_remove", "task_id": null }),
        );
        Ok(serde_json::json!({ "removed": removed }))
    })
    .await
    .map_err(|e| format!("Learning corrections worker failed: {e}"))?
}
/// Approve one learning correction, promoting it into the example pool.
/// The vault write runs on a blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_correction_approve(
    correction_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let approved = learning_corrections::approve_learning_correction_from_vault(
            vault_mut,
            &vault_root,
            &correction_id,
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_correction_approve", "task_id": null }),
        );
        Ok(serde_json::json!({ "correction": approved }))
    })
    .await
    .map_err(|e| format!("Learning corrections worker failed: {e}"))?
}
/// Save a preference, either directly from the user or by promoting an
/// approved correction. The mutex ordering (load first, release, then the
/// provider write that re-takes the lock) is preserved verbatim inside
/// the blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_preference_save(
    text: String,
    origin_correction_id: Option<String>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    // W05 preference authority: bind the queued operation to the current session.
    let session = SkillSession::capture(&state)?;
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    let vault_id = state
        .vault_id
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();

    tauri::async_runtime::spawn_blocking(move || {
        let _scope = crate::session_commit::post_run(|| {
            vault_arc
                .lock()
                .is_ok_and(|g| g.as_ref().is_some_and(|v| session.check(&app, v).is_ok()))
        })
        .ok_or("Preference session changed. Refresh and review again.")?;
        if vault_id != session.id {
            return Err("Preference owner changed".to_owned());
        }
        let review_scope = session
            .digest(&"reply-defaults-v1")?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let text = if let Some(payload) = text.trim().strip_prefix("unoone:reviewed:v1:") {
            let (scope, body) = payload.split_once('|').ok_or("Review the default first")?;
            if scope != review_scope {
                return Err("Preference review expired".to_owned());
            }
            format!("unoone:reviewed:v1:{body}")
        } else {
            text
        };
        // Correction promotion: verify the correction against the vault FIRST,
        // and release the vault mutex before the provider write (the provider
        // takes the same mutex internally — holding it here would deadlock).
        let origin = origin_correction_id
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty());
        if let Some(correction_id) = origin {
            let vault_opt = vault_arc
                .lock()
                .map_err(|e| format!("State lock error: {}", e))?;
            let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
            let correction =
                learning_corrections::load_learning_corrections_from_vault(&vault_root, vault)
                    .into_iter()
                    .find(|c| c.correction_id == correction_id);
            let Some(correction) = correction else {
                return Err("Unknown learning correction".into());
            };
            if correction.status != learning_corrections::STATUS_APPROVED_EXAMPLE {
                return Err(
                    "Only an approved correction can become a preference; approve it first.".into(),
                );
            }
            if correction.declared_type != learning_corrections::TYPE_PREFERENCE {
                return Err("Only preference-type corrections can become preferences.".into());
            }
        }
        let view = learning_preferences::save_preference(
            Arc::clone(&vault_arc),
            &vault_id,
            &text,
            if origin.is_some() {
                learning_preferences::PREFERENCE_SOURCE_CORRECTION
            } else {
                learning_preferences::PREFERENCE_SOURCE_USER
            },
            origin,
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_preference_save", "task_id": null }),
        );
        Ok(serde_json::json!({ "preference": view }))
    })
    .await
    .map_err(|e| format!("Learning preferences worker failed: {e}"))?
}
/// List learned preferences for the current vault identity (read-only;
/// locked vault -> honest empty list). The internal lock discipline of
/// list_preferences is preserved inside the blocking worker (wedge cure
/// 2026-11-13).
#[tauri::command]
async fn learning_preference_list(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    if !state.is_unlocked_mirror() {
        return Ok(serde_json::json!({"preferences": []}));
    }
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    // W05 preference authority: bind the queued operation to the current session.
    let session = SkillSession::capture(&state)?;
    let vault_arc = state.vault.clone();
    let vault_id = state
        .vault_id
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();

    tauri::async_runtime::spawn_blocking(move || {
        let _scope = crate::session_commit::post_run(|| {
            vault_arc
                .lock()
                .is_ok_and(|g| g.as_ref().is_some_and(|v| session.check(&app, v).is_ok()))
        })
        .ok_or("Preference session changed. Refresh and review again.")?;
        if vault_id != session.id {
            return Err("Preference owner changed".to_owned());
        }
        let review_scope = session
            .digest(&"reply-defaults-v1")?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .is_none()
        {
            return Ok(serde_json::json!({ "preferences": [] }));
        }
        let preferences =
            learning_preferences::list_preferences(Arc::clone(&vault_arc), &vault_id)?;
        if session != SkillSession::capture(&app.state::<DesktopVaultState>())? {
            return Err("Preference session changed".to_owned());
        }
        Ok(serde_json::json!({ "preferences": preferences, "review_scope": review_scope }))
    })
    .await
    .map_err(|e| format!("Learning preferences worker failed: {e}"))?
}
/// Remove one learned preference. The vault write runs on a blocking
/// worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_preference_remove(
    pref_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    // W05 preference authority: bind the queued operation to the current session.
    let session = SkillSession::capture(&state)?;
    let vault_arc = state.vault.clone();
    let vault_id = state
        .vault_id
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();

    tauri::async_runtime::spawn_blocking(move || {
        let _scope = crate::session_commit::post_run(|| {
            vault_arc
                .lock()
                .is_ok_and(|g| g.as_ref().is_some_and(|v| session.check(&app, v).is_ok()))
        })
        .ok_or("Preference session changed. Refresh and review again.")?;
        if vault_id != session.id {
            return Err("Preference owner changed".to_owned());
        }
        let review_scope = session
            .digest(&"reply-defaults-v1")?
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let pref_id = if pref_id.trim().starts_with("owner-default-") {
            let (id, scope) = pref_id
                .trim()
                .split_once('|')
                .ok_or("Review removal first")?;
            if scope != review_scope {
                return Err("Preference review expired".to_owned());
            }
            id.to_owned()
        } else {
            pref_id
        };
        let removed = learning_preferences::remove_preference(
            Arc::clone(&vault_arc),
            &vault_id,
            pref_id.trim(),
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_preference_remove", "task_id": null }),
        );
        Ok(serde_json::json!({ "removed": if removed { 1 } else { 0 } }))
    })
    .await
    .map_err(|e| format!("Learning preferences worker failed: {e}"))?
}

// Capture the dispatch identity before queuing work. The mirrors alone never
// authorize a read or a write: check the live Vault under its authority lock.
#[derive(Clone, PartialEq, Eq)]
struct SkillSession {
    epoch: u64,
    id: String,
    root: PathBuf,
}
const SKILL_CHANGED: &str = "Vault or skill changed. Reload and review before trying again.";

impl SkillSession {
    fn capture(state: &DesktopVaultState) -> Result<Self, String> {
        let epoch = state.lock_epoch.load(Ordering::SeqCst);
        if !state.is_unlocked_mirror() {
            return Err("Unlock the vault first".into());
        }
        let id = state.vault_id.lock().map_err(|_| SKILL_CHANGED)?.clone();
        let root = PathBuf::from(state.vault_root.lock().map_err(|_| SKILL_CHANGED)?.clone());
        if id.trim().is_empty()
            || root.as_os_str().is_empty()
            || epoch != state.lock_epoch.load(Ordering::SeqCst)
        {
            return Err(SKILL_CHANGED.into());
        }
        Ok(Self { epoch, id, root })
    }

    fn check(&self, app: &tauri::AppHandle, vault: &Vault) -> Result<(), String> {
        app.state::<startup::StartupCoordinator>()
            .require_selected_root(&self.root)?;
        if !vault.is_unlocked()
            || vault.vault_id() != Some(self.id.as_str())
            || vault.vault_root() != self.root.as_path()
            || &Self::capture(&app.state::<DesktopVaultState>())? != self
        {
            return Err(SKILL_CHANGED.into());
        }
        Ok(())
    }

    // A timestamp is a compare-and-set token, not proof that this row was
    // shown in this session. Bind the entire listed row (including workspace,
    // origin and legacy catalog metadata) without retaining any plaintext.
    fn digest(&self, row: &impl serde::Serialize) -> Result<[u8; 32], String> {
        use sha2::{Digest, Sha256};
        let bytes = serde_json::to_vec(&(self.epoch, &self.id, &self.root, row))
            .map_err(|_| SKILL_CHANGED)?;
        Ok(Sha256::digest(bytes).into())
    }
}

type SkillReviews = Mutex<Vec<[u8; 32]>>;
static PROCEDURE_REVIEWS: SkillReviews = Mutex::new(Vec::new());
static CATALOG_REVIEWS: SkillReviews = Mutex::new(Vec::new());

fn remember_skill_list<T: serde::Serialize>(
    session: &SkillSession,
    reviews: &SkillReviews,
    rows: &[T],
) -> Result<(), String> {
    let digests = rows
        .iter()
        .map(|row| session.digest(row))
        .collect::<Result<Vec<_>, _>>()?;
    *reviews.lock().map_err(|_| SKILL_CHANGED)? = digests;
    Ok(())
}

fn require_skill_review(
    session: &SkillSession,
    reviews: &SkillReviews,
    row: &impl serde::Serialize,
    current: &str,
    expected: &str,
) -> Result<(), String> {
    if expected.trim().is_empty()
        || current != expected
        || !reviews
            .lock()
            .map_err(|_| SKILL_CHANGED)?
            .contains(&session.digest(row)?)
    {
        return Err(SKILL_CHANGED.into());
    }
    Ok(())
}

fn reviewed_procedure(
    session: &SkillSession,
    vault: &Vault,
    id: &str,
    expected: &str,
) -> Result<(), String> {
    let row = learning_skills::load_learning_skills_from_vault(&session.root, vault)
        .into_iter()
        .find(|s| s.skill_id == id)
        .ok_or(SKILL_CHANGED)?;
    learning_skills::validate_learning_skill(&row)?;
    // A reviewed row and its exact revision are mandatory for every mutation.
    require_skill_review(session, &PROCEDURE_REVIEWS, &row, &row.updated_at, expected)
}

fn reviewed_catalog_item(
    session: &SkillSession,
    vault: &Vault,
    key: &str,
    expected: &str,
) -> Result<(), String> {
    let row = learning_skills::load_imported_skills_from_vault(&session.root, vault)
        .into_iter()
        .find(|s| s.skill_key == key)
        .ok_or(SKILL_CHANGED)?;
    require_skill_review(session, &CATALOG_REVIEWS, &row, &row.updated_at, expected)
}

// Never take the Vault mutex on the UI thread. Keep one authority guard
// through review, mutation and response construction, then notify unlocked.
async fn skill_worker(
    app: tauri::AppHandle,
    session: SkillSession,
    update: Option<&'static str>,
    work: impl FnOnce(&tauri::AppHandle, &SkillSession, &mut Vault) -> Result<serde_json::Value, String>
        + Send
        + 'static,
) -> Result<serde_json::Value, String> {
    let dispatch = session.clone();
    let response_app = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
        let state = app.state::<DesktopVaultState>();
        let mut live = state.vault.lock().map_err(|_| SKILL_CHANGED)?;
        let vault = live.as_mut().ok_or(SKILL_CHANGED)?;
        session.check(&app, vault)?;
        let result = work(&app, &session, vault)?;
        session.check(&app, vault)?;
        drop(live);
        if let Some(command) = update {
            let _ = app.emit(
                knowledge_commands::UPDATED_EVENT,
                serde_json::json!({"command":command,"task_id":null}),
            );
        }
        Ok(result)
    })
    .await
    .map_err(|_| "Learning skills worker failed".to_owned())??;
    // A blocked async executor can resume after an intervening lock.
    if SkillSession::capture(&response_app.state::<DesktopVaultState>())? != dispatch {
        return Err(SKILL_CHANGED.into());
    }
    Ok(result)
}

#[tauri::command]
async fn learning_skill_save(
    title: String,
    steps: String,
    origin_correction_id: Option<String>,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let session = SkillSession::capture(&state)?;
    skill_worker(
        app,
        session,
        Some("learning_skill_save"),
        move |app, session, vault| {
            let workspace = if let Some(id) = origin_correction_id.as_deref() {
                let correction = learning_corrections::load_learning_corrections_from_vault(
                    &session.root,
                    vault,
                )
                .into_iter()
                .find(|c| c.correction_id == id)
                .ok_or("Unknown learning correction")?;
                learning_corrections::validate_learning_correction(&correction)?;
                if correction.status != learning_corrections::STATUS_APPROVED_EXAMPLE
                    || correction.declared_type != learning_corrections::TYPE_WORKFLOW
                    || correction.original_text != title
                    || correction.corrected_text != steps
                {
                    return Err("Review the current approved workflow before promoting it.".into());
                }
                correction.workspace
            } else {
                learning_skills::WORKSPACE_PERSONAL.to_owned()
            };
            let item = learning_skills::learning_skill_new(
                &title,
                &steps,
                origin_correction_id,
                &workspace,
            )?;
            // Content IDs do not include workspace or provenance. Save is create-only:
            // never silently replace a verified row or relabel a company procedure.
            if learning_skills::load_learning_skills_from_vault(&session.root, vault)
                .iter()
                .any(|s| s.skill_id == item.skill_id)
            {
                return Err("This procedure already exists. No existing skill was changed.".into());
            }
            session.check(app, vault)?;
            let saved = learning_skills::save_learning_skill_to_vault(vault, &session.root, &item)?;
            Ok(serde_json::json!({"skill":saved}))
        },
    )
    .await
}

#[tauri::command]
async fn learning_skill_revise(
    skill_id: String,
    title: String,
    steps: String,
    expected_revision: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let session = SkillSession::capture(&state)?;
    skill_worker(
        app,
        session,
        Some("learning_skill_revise"),
        move |app, session, vault| {
            reviewed_procedure(session, vault, &skill_id, &expected_revision)?;
            session.check(app, vault)?;
            let skill = learning_skills::revise_learning_skill_in_vault(
                vault,
                &session.root,
                &skill_id,
                &title,
                &steps,
            )?;
            Ok(serde_json::json!({"skill":skill}))
        },
    )
    .await
}

#[tauri::command]
async fn learning_skill_list(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    if !state.is_unlocked_mirror() {
        return Ok(serde_json::json!({"skills":[],"locked":true}));
    }
    let session = SkillSession::capture(&state)?;
    skill_worker(app, session, None, move |_app, session, vault| {
        let mut skills = learning_skills::load_learning_skills_from_vault(&session.root, vault);
        skills.retain(|s| learning_skills::validate_learning_skill(s).is_ok());
        remember_skill_list(session, &PROCEDURE_REVIEWS, &skills)?;
        Ok(serde_json::json!({"skills":skills,"locked":false}))
    })
    .await
}

#[tauri::command]
async fn learning_skill_builtin_install(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let session = SkillSession::capture(&state)?;
    skill_worker(
        app,
        session,
        Some("learning_skill_builtin_install"),
        move |_app, session, vault| {
            let (added, enabled, already_enabled) =
                learning_skills::install_builtin_skills_into_vault(vault, &session.root)?;
            Ok(serde_json::json!({
                "added": added,
                "enabled": enabled,
                "already_enabled": already_enabled,
                "total": learning_skills::builtin_skill_count()
            }))
        },
    )
    .await
}

#[tauri::command]
async fn learning_skill_catalog_list(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    if !state.is_unlocked_mirror() {
        return Ok(serde_json::json!({"skills":[],"locked":true}));
    }
    let session = SkillSession::capture(&state)?;
    skill_worker(app, session, None, move |_app, session, vault| {
        let rows = learning_skills::load_imported_skills_from_vault(&session.root, vault);
        remember_skill_list(session, &CATALOG_REVIEWS, &rows)?;
        let skills = rows
            .into_iter()
            .map(|skill| {
                let unavailable = learning_skills::imported_skill_unmapped_capabilities(&skill);
                let mut value = serde_json::json!(skill);
                value["unavailable_capabilities"] = serde_json::json!(unavailable);
                value
            })
            .collect::<Vec<_>>();
        Ok(serde_json::json!({"skills":skills,"locked":false}))
    })
    .await
}

#[tauri::command]
async fn learning_skill_catalog_approve(
    skill_key: String,
    expected_revision: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let session = SkillSession::capture(&state)?;
    skill_worker(
        app,
        session,
        Some("learning_skill_catalog_approve"),
        move |app, session, vault| {
            reviewed_catalog_item(session, vault, &skill_key, &expected_revision)?;
            session.check(app, vault)?;
            let result = learning_skills::approve_imported_skill_from_vault(
                vault,
                &session.root,
                &skill_key,
            )?;
            Ok(serde_json::json!({"skill":result}))
        },
    )
    .await
}

#[tauri::command]
async fn learning_skill_catalog_remove(
    skill_key: String,
    expected_revision: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let session = SkillSession::capture(&state)?;
    skill_worker(
        app,
        session,
        Some("learning_skill_catalog_remove"),
        move |app, session, vault| {
            reviewed_catalog_item(session, vault, &skill_key, &expected_revision)?;
            session.check(app, vault)?;
            let result = learning_skills::remove_imported_skill_from_vault(
                vault,
                &session.root,
                &skill_key,
            )?;
            Ok(serde_json::json!({"removed":result}))
        },
    )
    .await
}

#[tauri::command]
async fn learning_skill_verify(
    skill_id: String,
    expected_revision: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let session = SkillSession::capture(&state)?;
    skill_worker(
        app,
        session,
        Some("learning_skill_verify"),
        move |app, session, vault| {
            reviewed_procedure(session, vault, &skill_id, &expected_revision)?;
            session.check(app, vault)?;
            let result =
                learning_skills::verify_learning_skill_from_vault(vault, &session.root, &skill_id)?;
            Ok(serde_json::json!({"skill":result}))
        },
    )
    .await
}

#[tauri::command]
async fn learning_skill_remove(
    skill_id: String,
    expected_revision: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let session = SkillSession::capture(&state)?;
    skill_worker(
        app,
        session,
        Some("learning_skill_remove"),
        move |app, session, vault| {
            reviewed_procedure(session, vault, &skill_id, &expected_revision)?;
            session.check(app, vault)?;
            let result =
                learning_skills::remove_learning_skill_from_vault(vault, &session.root, &skill_id)?;
            Ok(serde_json::json!({"removed":result}))
        },
    )
    .await
}

fn validate_skill_history(
    records: &[inbharat_harness_core::providers::MemoryRecord],
    namespace: &str,
) -> Result<(), String> {
    if records.len() > 256
        || records.iter().any(|row| {
            row.scope != inbharat_harness_core::providers::MemoryScope::Project
                || row.namespace != namespace
                || row.validate().is_err()
        })
    {
        return Err("Unexpected project history; no drafts were saved.".into());
    }
    Ok(())
}

/// One-shot permission, never cached. Search locks the shared vault itself and
/// may repair its index, so exclude replacement unlocks across the entire search.
#[tauri::command]
async fn learning_skill_autobuild(
    allow_history_analysis: bool,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;

    if !allow_history_analysis {
        return Err("AutoSkill requires your explicit one-time permission to analyze recent project run history.".into());
    }
    let session = SkillSession::capture(&state)?;
    let reader = app.clone();
    let source = session.clone();
    let (candidates, scanned) =
        tauri::async_runtime::spawn_blocking(move || -> Result<_, String> {
            let state = reader.state::<DesktopVaultState>();
            let _operation = local_vault::OPERATIONS.lock().map_err(|_| SKILL_CHANGED)?;
            let check = || -> Result<(), String> {
                let live = state.vault.lock().map_err(|_| SKILL_CHANGED)?;
                source.check(&reader, live.as_ref().ok_or(SKILL_CHANGED)?)
            };
            check()?;
            let memory = pai_harness_adapter::PaiVaultMemoryProvider::new(
                Arc::clone(&state.vault),
                pai_harness_adapter::PaiVaultMemoryProviderConfig {
                    origin_platform: "DESKTOP".to_owned(),
                    origin_device_id: "unoone-power".to_owned(),
                    ..Default::default()
                },
            )
            .map_err(|_| "Could not open the encrypted run-history index")?;
            let query = inbharat_harness_core::providers::MemoryQuery {
                scope: inbharat_harness_core::providers::MemoryScope::Project,
                namespace: Some(source.id.clone()),
                text: String::new(),
                limit: 256,
            };
            let records = inbharat_harness_core::providers::MemoryProvider::search(&memory, &query)
                .map_err(|_| "Could not read completed task history")?;
            check()?;
            drop(_operation);
            let scanned = records.len();
            // Fail the entire request on a foreign namespace. Do not filter
            // away conflicting IDs before the builder checks duplicate evidence.
            validate_skill_history(&records, &source.id)?;
            Ok((
                learning_skills::build_auto_skill_candidates(&records),
                scanned,
            ))
        })
        .await
        .map_err(|_| "AutoSkill worker failed")??;
    skill_worker(
        app,
        session,
        Some("learning_skill_autobuild"),
        move |_app, session, vault| {
            let created =
                learning_skills::save_auto_skill_candidates(vault, &session.root, &candidates)?;
            Ok(serde_json::json!({
                "created": created,
                "suggestions": candidates.len(),
                "history_records_scanned": scanned
            }))
        },
    )
    .await
}

#[cfg(test)]
mod skill_command_tests {
    use super::*;
    #[test]
    fn review_requires_listed_row_revision_workspace_and_session() {
        let s = SkillSession {
            epoch: 1,
            id: "v".into(),
            root: "a".into(),
        };
        let reviews = Mutex::new(Vec::new());
        let mut row =
            learning_skills::learning_skill_new("Title", "Steps", None, "personal").unwrap();
        let rev = row.updated_at.clone();
        let check =
            |session: &SkillSession, item: &learning_skills::LearningSkill, expected: &str| {
                require_skill_review(session, &reviews, item, &item.updated_at, expected)
            };
        assert!(check(&s, &row, &rev).is_err());
        remember_skill_list(&s, &reviews, std::slice::from_ref(&row)).unwrap();
        assert!(check(&s, &row, &rev).is_ok());
        for stale in ["", " ", "earlier"] {
            assert!(check(&s, &row, stale).is_err());
        }
        for changed in [
            SkillSession {
                epoch: 2,
                ..s.clone()
            },
            SkillSession {
                root: "b".into(),
                ..s.clone()
            },
            SkillSession {
                id: "w".into(),
                ..s.clone()
            },
        ] {
            assert!(check(&changed, &row, &rev).is_err());
        }
        row.workspace = "company".into();
        assert!(check(&s, &row, &rev).is_err());
        row.steps.push('!');
        assert!(learning_skills::validate_learning_skill(&row).is_err());
    }

    #[test]
    fn catalog_review_binds_even_legacy_metadata_and_provenance() {
        let session = SkillSession {
            epoch: 8,
            id: "vault".into(),
            root: "root".into(),
        };
        let reviews = Mutex::new(Vec::new());
        let mut row = serde_json::json!({
            "skill_key": "same-key", "updated_at": "same-revision",
            "requested_capabilities": ["file.read"], "source_run_count": 3
        });
        remember_skill_list(&session, &reviews, std::slice::from_ref(&row)).unwrap();
        let check = |item: &serde_json::Value| {
            require_skill_review(&session, &reviews, item, "same-revision", "same-revision")
        };
        assert!(check(&row).is_ok());
        row["source_run_count"] = serde_json::json!(6);
        assert!(check(&row).is_err());
        row["source_run_count"] = serde_json::json!(3);
        row["requested_capabilities"] = serde_json::json!(["file.write"]);
        assert!(check(&row).is_err());
    }

    #[test]
    fn discovery_rejects_foreign_or_invalid_history_batches() {
        use inbharat_harness_core::providers::{MemoryRecord, MemoryScope};
        let mut records = vec![MemoryRecord {
            id: "run-trail-1".into(),
            scope: MemoryScope::Project,
            namespace: "v".into(),
            attributes: Default::default(),
            content: "{}".into(),
        }];
        assert!(validate_skill_history(&records, "v").is_ok());
        assert!(validate_skill_history(&records, "other").is_err());
        records.push(records[0].clone());
        records[1].scope = MemoryScope::Conversation;
        assert!(validate_skill_history(&records, "v").is_err());
        records[1].scope = MemoryScope::Project;
        records[1].id.clear();
        assert!(validate_skill_history(&records, "v").is_err());
    }
}

#[tauri::command]
fn learning_model_facts(
    artifact_path: String,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // Scope gate (audit 2026-11-08): this read hashes file bytes, so it is
    // restricted to the actual model artifacts of THIS vault — a .gguf under
    // the vault's MODELS tree. Any other path is refused before a single
    // byte is read: the command must never become an arbitrary file-read or
    // digest oracle from a renderer.
    let vault_root = state
        .vault_root
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();
    gate_model_artifact_path(&artifact_path, std::path::Path::new(&vault_root))?;
    let facts =
        model_compat::base_facts_from_artifact(&std::path::PathBuf::from(artifact_path.trim()))?;
    Ok(serde_json::json!({ "facts": facts }))
}

/// Fast trainer-shape preflight for the Training tab. It reads the GGUF
/// header and the signed trainer base config only; it never hashes the
/// multi-GB model. `learning_training_start` repeats this check and then
/// performs full runtime/model integrity verification before a run exists.
#[tauri::command]
async fn learning_training_compatibility(
    artifact_path: String,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let artifact = gate_model_artifact_path(&artifact_path, &vault_root)?;
    let artifact_label = artifact.display().to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let result = crate::training_job::precheck_training_base_shape(
            &vault_root,
            &artifact,
            &artifact_label,
        );
        Ok(match result {
            Ok(()) => serde_json::json!({ "compatible": true, "reason": null }),
            Err(reason) => serde_json::json!({ "compatible": false, "reason": reason }),
        })
    })
    .await
    .map_err(|e| format!("training compatibility worker failed: {e}"))?
}

/// Pure scope rule for model-artifact reads (audit 2026-11-08): an absolute
/// path whose file name ends in `.gguf` (case-insensitive) and whose
/// canonical form stays under `models_root`. `..` segments and symlink
/// escapes fail the canonical check; the message never leaks the path back.
fn gate_model_artifact_path(
    artifact_path: &str,
    vault_root: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let path = std::path::PathBuf::from(artifact_path.trim());
    let models_root = vault_root.join("MODELS");
    let is_gguf = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.to_lowercase().ends_with(".gguf"));
    let under_root = path.canonicalize().ok().is_some_and(|c| {
        models_root
            .canonicalize()
            .ok()
            .is_some_and(|m| c.starts_with(&m))
    });
    if !path.is_absolute() || !is_gguf || !under_root {
        return Err("learning_model_facts reads model artifacts only: an absolute path to a .gguf under the package MODELS tree.".into());
    }
    Ok(path)
}

/// TRAINING admission probe (Phase-3 remainder, plan §J): every gate measured
/// LIVE at call time, honestly, read-only — this command never trains, never
/// writes. The verdict is `admitted:false` until the machine measurably clear
/// every gate AND the explicit long-running-workload consent exists; the
/// consent write path itself stays closed until the Phase-4 training trigger
/// (G1: the dataset row) opens after the trainer probe passes.
#[tauri::command]
async fn learning_training_admission(
    artifact_path: String,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let artifact = gate_model_artifact_path(&artifact_path, &vault_root)?;
    let weights_bytes = std::fs::metadata(&artifact)
        .map_err(|e| format!("The model artifact could not be measured: {}", e))?
        .len();
    // All observations are LIVE and independent; a failed probe stays None
    // and gates as UNMEASURED — never a fabricated pass (honesty rule §J).
    let device = crate::provisioning_probe::probe(&vault_root).await;
    let measured = |o: &unoone_model_admission::Observation<u64>| match o {
        unoone_model_admission::Observation::Detected(v) => Some(*v),
        _ => None,
    };
    let consent_present = training_admission::TrainingWorkloadConsentStore::open(&vault_root)?
        .current()?
        .is_some();
    let verdict =
        training_admission::training_admission(&training_admission::TrainingAdmissionInputs {
            weights_bytes,
            total_ram_bytes: measured(&device.total_ram_bytes),
            available_ram_bytes: measured(&device.available_ram_bytes),
            commit_available_bytes: llama::available_commit_bytes(),
            free_vram_bytes: measured(&device.available_vram_bytes),
            usable_storage_bytes: measured(&device.usable_storage_bytes),
            workload_consent_granted: consent_present,
        });
    let value = serde_json::to_value(&verdict).map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "artifact_bytes": weights_bytes,
        "workload_consent_present": consent_present,
        "measurements": {
            "total_ram_bytes": measured(&device.total_ram_bytes),
            "available_ram_bytes": measured(&device.available_ram_bytes),
            "commit_available_bytes": llama::available_commit_bytes(),
            "free_vram_bytes": measured(&device.available_vram_bytes),
            "usable_storage_bytes": measured(&device.usable_storage_bytes),
        },
        "verdict": value,
    }))
}

/// Compute the honest Material-readiness + weight-training summary reply
/// (Training-progress design `UNOONE-TRAINING-PROGRESS-DESIGN-2026-11-08.md`).
/// Pure counting over already-loaded live records: every number names its
/// denominator; no percentage is ever derived from a loss value; the
/// weight-training status is computed from real state (the workload-consent
/// record), never typed from a UI constant.
// Slice params mirror the reply's ledger shape; a single summary struct
// would bury which record set feeds each honest count.
#[allow(clippy::too_many_arguments)]
fn learning_progress_reply(
    sources: &[learning_sources::LearningSource],
    inbox: &[learning_inbox::LearningInboxItem],
    corrections: &[learning_corrections::LearningCorrection],
    preferences_len: usize,
    skills: &[learning_skills::LearningSkill],
    datasets: &[learning_dataset::LearningDatasetManifest],
    adapters: &[model_compat::AdapterEntry],
    workload_consent_present: bool,
) -> serde_json::Value {
    let sources_retrieval_enabled = sources.iter().filter(|s| s.include_in_retrieval).count();
    let sources_training_eligible = sources.iter().filter(|s| s.training_eligible).count();
    let sources_personal = sources.iter().filter(|s| s.workspace == "personal").count();
    let sources_company = sources.iter().filter(|s| s.workspace == "company").count();
    let inbox_near_duplicate_flagged = inbox
        .iter()
        .filter(|i| i.near_duplicate_of.is_some())
        .count();
    let corrections_approved = corrections
        .iter()
        .filter(|c| c.status == learning_corrections::STATUS_APPROVED_EXAMPLE)
        .count();
    let skills_verified = skills
        .iter()
        .filter(|s| s.status == learning_skills::STATUS_VERIFIED)
        .count();
    let datasets_personal = datasets
        .iter()
        .filter(|d| d.status == learning_dataset::DATASET_STATUS_READY)
        .filter(|d| d.workspace == "personal")
        .count();
    let datasets_company = datasets
        .iter()
        .filter(|d| d.status == learning_dataset::DATASET_STATUS_READY)
        .filter(|d| d.workspace == "company")
        .count();
    let dataset_rows_total: usize = datasets
        .iter()
        .filter(|d| d.status == learning_dataset::DATASET_STATUS_READY)
        .map(|d| d.row_count)
        .sum();
    let adapters_registered = adapters
        .iter()
        .filter(|a| a.status == model_compat::ADAPTER_STATUS_REGISTERED)
        .count();
    serde_json::json!({
        "material": {
            "sources_total": sources.len(),
            "sources_retrieval_enabled": sources_retrieval_enabled,
            "sources_training_eligible": sources_training_eligible,
            "sources_personal": sources_personal,
            "sources_company": sources_company,
            "inbox_total": inbox.len(),
            "inbox_near_duplicate_flagged": inbox_near_duplicate_flagged,
            "corrections_total": corrections.len(),
            "corrections_approved": corrections_approved,
            "preferences_total": preferences_len,
            "skills_total": skills.len(),
            "skills_verified": skills_verified,
            "datasets_total": datasets.len(),
            "datasets_ready_personal": datasets_personal,
            "datasets_ready_company": datasets_company,
            "dataset_rows_total": dataset_rows_total,
            "adapters_registered": adapters_registered,
        },
        "weight_training": {
            // Computed from the real workload-consent record, not a constant:
            // the grant write path is dormant-by-design until the Phase-4
            // trainer build passes its gates, so an absent record is the
            // honest "not provisioned on this machine" state.
            "status": if workload_consent_present {
                "consent_recorded"
            } else {
                "not_provisioned"
            },
            "detail": if workload_consent_present {
                "A long-running training workload consent exists on this vault; the trainer build decision is recorded separately."
            } else {
                "Weight training needs the consented trainer provisioning on this machine. Your material is being organized in the rungs above; nothing is simulated."
            },
        },
    })
}

/// Read-only teaching summary for the Training tab (Training-progress design,
/// 2026-11-08): aggregates ONLY the live learning records each lane already
/// exposes, plus the honest weight-training status. No caching, no derived
/// percentage, locked vault → an all-zero honest state. main-window read is
/// not gated (read-only), matching every other learning list command.
#[tauri::command]
async fn learning_progress_summary(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    let vault_id = state
        .vault_id
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();

    tauri::async_runtime::spawn_blocking(move || {
        let locked = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .is_none();
        if locked {
            let mut locked_reply = learning_progress_reply(&[], &[], &[], 0, &[], &[], &[], false);
            locked_reply["locked"] = serde_json::json!(true);
            return Ok(locked_reply);
        }
        {
            // Preferences read through their own lock discipline first — this
            // run of loaders takes the vault guard BELOW, so the preference
            // call must happen while no guard of the same mutex is held
            // (list_preferences locks the vault mutex internally).
            let preferences_len =
                learning_preferences::list_preferences(Arc::clone(&vault_arc), &vault_id)?.len();
            let vault_opt = vault_arc
                .lock()
                .map_err(|e| format!("State lock error: {}", e))?;
            let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
            let sources = learning_sources::load_learning_sources_from_vault(&vault_root, vault);
            let inbox = learning_inbox::load_learning_inbox_from_vault(&vault_root, vault);
            let corrections =
                learning_corrections::load_learning_corrections_from_vault(&vault_root, vault);
            let skills = learning_skills::load_learning_skills_from_vault(&vault_root, vault);
            let datasets = learning_dataset::load_dataset_manifests_from_vault(&vault_root, vault);
            let adapters = model_compat::load_adapter_entries_from_vault(&vault_root, vault);
            let workload_consent_present =
                training_admission::TrainingWorkloadConsentStore::open(&vault_root)?
                    .current()?
                    .is_some();
            Ok(learning_progress_reply(
                &sources,
                &inbox,
                &corrections,
                preferences_len,
                &skills,
                &datasets,
                &adapters,
                workload_consent_present,
            ))
        }
    })
    .await
    .map_err(|e| format!("Learning summary worker failed: {e}"))?
}
const TRAINING_CONSENT_SENTENCE: &str =
    "I authorize UnoOne to prepare this source's material for local model training on this machine.";

const TRAINING_WORKLOAD_CONSENT_SENTENCE: &str =
    "I authorize UnoOne to fine-tune the declared base model on this machine using only rows I approved in the selected dataset, and to let my assistant load the resulting adapter.";

/// List registered LoRA adapter bindings (loadable adapter entries from
/// the vault; read-only, locked vault -> honest empty). The vault scan
/// runs on a blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_adapter_list(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "adapters": [] }));
        };
        let adapters = model_compat::load_adapter_entries_from_vault(&vault_root, vault);
        Ok(serde_json::json!({ "adapters": adapters }))
    })
    .await
    .map_err(|e| format!("Learning adapters worker failed: {e}"))?
}
/// Check a base model sha256 against a registered adapter binding
/// (loadability gate). The vault scan runs on a blocking worker (wedge
/// cure 2026-11-13).
#[tauri::command]
async fn learning_adapter_compat_check(
    base_sha256: String,
    adapter_id: String,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
        let found = model_compat::load_adapter_entries_from_vault(&vault_root, vault)
            .into_iter()
            .find(|a| a.adapter_id == adapter_id.trim());
        let Some(entry) = found else {
            return Err("Unknown adapter binding".into());
        };
        match model_compat::compat_check(base_sha256.trim(), &entry) {
            Ok(()) => Ok(serde_json::json!({ "compatible": true })),
            Err(reason) => Ok(serde_json::json!({ "compatible": false, "reason": reason })),
        }
    })
    .await
    .map_err(|e| format!("Learning adapters worker failed: {e}"))?
}
/// Remove one LoRA adapter binding registration. The vault write runs
/// on a blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_adapter_remove(
    adapter_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let removed = model_compat::remove_adapter_entry_from_vault(
            vault_mut,
            &vault_root,
            adapter_id.trim(),
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_adapter_remove", "task_id": null }),
        );
        Ok(serde_json::json!({ "removed": removed }))
    })
    .await
    .map_err(|e| format!("Learning adapters worker failed: {e}"))?
}
/// Build a training dataset manifest from approved rows
/// (consent-gated): the .gguf artifact is scope-checked and SHA-256
/// hashed, rows are collected from the vault, near-duplicates are scanned
/// via the resident embed leaf (never auto-booting a model), and the
/// manifest is persisted. The hashing + vault work run on a blocking
/// worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_dataset_build(
    artifact_path: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let path = gate_model_artifact_path(&artifact_path, &vault_root)?;
        crate::provisioning::safe_regular_file(&path)?;
        // The digest comes from the real bytes, exactly as model facts reads it.
        let base_sha256 = llama::ModelManager::sha256_file_runtime(&path)?;
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let rows = learning_dataset::collect_rows_from_vault(
            &vault_root,
            vault_mut,
            learning_corrections::WORKSPACE_PERSONAL,
        );
        // The near-duplicate scan runs only when the embed leaf is ALREADY
        // serving; building never boots a model by itself.
        let manifest = match embed_runtime::peek_embed_service() {
            Some(port) => {
                let client = embed_client::EmbedClient::new(port);
                let embed = move |t: &str| {
                    client
                        .embed_texts(&[t.to_string()])
                        .ok()
                        .and_then(|mut v| v.pop())
                };
                learning_dataset::build_from_rows(
                    &base_sha256,
                    Some(&embed),
                    learning_corrections::WORKSPACE_PERSONAL,
                    rows,
                )?
            }
            None => learning_dataset::build_from_rows(
                &base_sha256,
                None,
                learning_corrections::WORKSPACE_PERSONAL,
                rows,
            )?,
        };
        let saved =
            learning_dataset::save_dataset_manifest_to_vault(vault_mut, &vault_root, &manifest)?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_dataset_build", "task_id": null }),
        );
        Ok(serde_json::json!({ "dataset": saved }))
    })
    .await
    .map_err(|e| format!("Learning dataset worker failed: {e}"))?
}
/// List dataset manifests (read-only, locked vault -> honest empty).
/// The vault scan runs on a blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_dataset_list(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let Some(vault) = vault_opt.as_ref() else {
            return Ok(serde_json::json!({ "datasets": [] }));
        };
        let datasets = learning_dataset::load_dataset_manifests_from_vault(&vault_root, vault);
        Ok(serde_json::json!({ "datasets": datasets }))
    })
    .await
    .map_err(|e| format!("Learning dataset worker failed: {e}"))?
}
/// Remove one dataset manifest. The tombstone write runs on a blocking
/// worker (wedge cure 2026-11-13).
#[tauri::command]
async fn learning_dataset_remove(
    dataset_id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );

    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let removed = learning_dataset::remove_dataset_manifest_from_vault(
            vault_mut,
            &vault_root,
            dataset_id.trim(),
        )?;
        let _ = app.emit(
            knowledge_commands::UPDATED_EVENT,
            serde_json::json!({ "command": "learning_dataset_remove", "task_id": null }),
        );
        Ok(serde_json::json!({ "removed": removed }))
    })
    .await
    .map_err(|e| format!("Learning dataset worker failed: {e}"))?
}
/// Report the G3 TRAIN-workload consent status for this vault (read
/// side). The vault check runs on a blocking worker (wedge cure
/// 2026-11-13).
#[tauri::command]
fn learning_training_consent_status(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault_root = std::path::PathBuf::from(match state.vault_root.lock() {
        Ok(g) => g.clone(),
        Err(_) => return Err("State lock error".into()),
    });
    let store = training_admission::TrainingWorkloadConsentStore::open(vault_root.as_path())?;
    // A locked/private-dir store is honestly "absent".
    let current: Option<training_admission::WorkloadConsentRecord> =
        store.current().unwrap_or_default();
    Ok(serde_json::json!({
        "present": current.is_some(),
        "consented_at": current.as_ref().map(|c| c.consented_at.clone()),
        "revoked": current.is_none(),
        "sentence": TRAINING_WORKLOAD_CONSENT_SENTENCE,
    }))
}

#[tauri::command]
async fn learning_lineage(
    state: tauri::State<'_, DesktopVaultState>,
    knowledge: tauri::State<'_, knowledge_commands::KnowledgeState>,
) -> Result<serde_json::Value, String> {
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {e}"))?
            .clone(),
    );
    let _ = (vault, vault_root, knowledge);
    Ok(serde_json::json!({
        "nodes": {},
        "edges": [
            {"from": "memory", "to": "training_dataset", "enabled": false, "note": "opt-in consent; per-conversation exclusion"},
            {"from": "knowledge", "to": "learning_source", "enabled": true, "note": "knowledge records remain separate from training rows"},
            {"from": "learning_source", "to": "learning_inbox", "enabled": true, "note": "staged source material"},
            {"from": "learning_inbox", "to": "training_dataset", "enabled": true, "note": "only training-eligible sources"},
            {"from": "training_dataset", "to": "training_job", "enabled": true, "note": "dataset admission + workload consent"},
            {"from": "training_job", "to": "adapter", "enabled": true, "note": "adapter registration only after eval"},
            {"from": "adapter", "to": "eval", "enabled": true, "note": "zero-tolerance leakage gate"},
        ],
    }))
}

#[tauri::command]
async fn learning_chat_memory_consent_status(
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {e}"))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let guard = vault.lock().map_err(|_| "Vault unavailable")?;
        let v = guard.as_ref().ok_or("Unlock the original Vault")?;
        let consent = learning_dataset::load_chat_memory_training_consent(&vault_root, v);
        Ok(serde_json::json!({
            "present": consent.as_ref().is_some_and(|c| c.granted),
            "granted": consent.as_ref().is_some_and(|c| c.granted),
            "excluded_conversations": consent.as_ref().map(|c| c.excluded_conversations.clone()).unwrap_or_default(),
            "sentence": learning_dataset::CHAT_MEMORY_TRAINING_CONSENT_SENTENCE,
        }))
    })
    .await
    .map_err(|e| format!("chat-memory consent worker failed: {e}"))?
}

#[tauri::command]
async fn learning_chat_memory_consent_grant(
    ack: String,
    excluded_conversations: Option<Vec<String>>,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {e}"))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = vault.lock().map_err(|_| "Vault unavailable")?;
        let v = guard.as_mut().ok_or("Unlock the original Vault")?;
        let consent = learning_dataset::grant_chat_memory_training_consent(
            v,
            &vault_root,
            &ack,
            excluded_conversations.unwrap_or_default(),
        )?;
        Ok(serde_json::json!({ "granted": consent.granted, "excluded_conversations": consent.excluded_conversations }))
    })
    .await
    .map_err(|e| format!("chat-memory consent worker failed: {e}"))?
}

#[tauri::command]
async fn learning_chat_memory_consent_revoke(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {e}"))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = vault.lock().map_err(|_| "Vault unavailable")?;
        let v = guard.as_mut().ok_or("Unlock the original Vault")?;
        let removed = learning_dataset::revoke_chat_memory_training_consent(v, &vault_root)?;
        Ok(serde_json::json!({ "revoked": true, "removed": removed }))
    })
    .await
    .map_err(|e| format!("chat-memory consent worker failed: {e}"))?
}

/// Grant the long-running workload consent (G3). The `ack` must BE the
/// sentence — a paraphrase is refused, byte-matched like every consent gate.
#[tauri::command]
fn learning_training_consent_grant(
    ack: String,
    note: Option<String>,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let ack = ack.trim().replace("  ", " "); // collapse display-wrapping only
    if !ack.eq(TRAINING_WORKLOAD_CONSENT_SENTENCE) {
        return Err(
            "G3: the consent must be the exact recorded sentence, not a paraphrase. Nothing here trains on a reworded consent.".into(),
        );
    }
    if note.as_deref().map(|n| n.len() > 256).unwrap_or(false) {
        return Err("note exceeds 256 characters".into());
    }
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let store = training_admission::TrainingWorkloadConsentStore::open(vault_root.as_path())?;
    store.grant(&learning_dataset::now_iso(), note)?;
    Ok(serde_json::json!({ "granted": true }))
}

/// Revoke the workload consent (a running job is NOT killed by a revoke —
/// a revoke is consent hygiene; the live job's cancellation is explicit).
#[tauri::command]
async fn learning_training_consent_revoke(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = crate::session_commit::post_run(|| {
            app.state::<DesktopVaultState>()
                .lock_epoch
                .load(Ordering::SeqCst)
                == epoch
        })
        .ok_or("Session changed")?;
        let state = app.state::<DesktopVaultState>();
        let live = state.vault.lock().map_err(|_| "Vault unavailable")?;
        let v = live
            .as_ref()
            .filter(|v| v.is_unlocked())
            .ok_or("Unlock first")?;
        let store = training_admission::TrainingWorkloadConsentStore::open(v.vault_root())?;
        if state.lock_epoch.load(Ordering::SeqCst) != epoch {
            return Err("Vault changed".to_string());
        }
        store.revoke()?;
        Ok(serde_json::json!({"revoked":true}))
    })
    .await
    .map_err(|_| "Revocation interrupted".to_string())?
}

/// The Training tab's status read: runtime leaf (hot-verified), consent,
/// live job + polled advancement (the poll is also the detached-pipeline's
/// health check), recent job records, adapters, and the PROPOSAL-ONLY
/// auto-tune ladder.
#[tauri::command]
async fn learning_training_status(
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    model_state: tauri::State<'_, crate::llama::ModelManagerState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    // 1. Runtime leaf (hot-verified: manifest+signature+inter+worker).
    let runtime =
        match crate::training_runtime::verify_runtime_hot(&vault_root.display().to_string()) {
            Ok(r) => {
                // The contract marker lives here: `provisioned: true` (see
                // `resolved_json` — a bare struct serialization carries no
                // `provisioned` and the UI would hide a verified runtime).
                crate::training_runtime::resolved_json(&r)
            }
            Err(e) => serde_json::json!({
                "provisioned": false,
                "reason": e,
            }),
        };
    // 2. Consent.
    let consent = {
        let store = training_admission::TrainingWorkloadConsentStore::open(vault_root.as_path())?;
        store.current().unwrap_or(None)
    };
    // 3. Live job + the orchestrator's poll (advances the pipeline). The
    // poll takes the vault Arc and holds only per-step short locks.
    let poll = crate::training_job::poll_training_job(
        &state.vault,
        &vault_root,
        model_busy_check(&model_state),
    )
    .await
    .unwrap_or_else(|e| crate::training_job::JobPollOutcome {
        status_changed: false,
        job_id: String::new(),
        new_status: String::new(),
        notes: vec![e],
        loss_tail: None,
    });
    // 4. Job records + adapters.
    let (jobs, adapters, datasets, proposal) = {
        let vault_opt = state
            .vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        match vault_opt.as_ref() {
            Some(vault) => {
                let jobs = crate::training_job::load_job_records_from_vault(&vault_root, vault);
                let adapters = model_compat::load_adapter_entries_from_vault(&vault_root, vault);
                let datasets =
                    learning_dataset::load_dataset_manifests_from_vault(&vault_root, vault);
                let live_busy = crate::training_job::live_job_info().is_some();
                // Proposal ladder (NEVER a launch): a proposal shows only
                // when a READY dataset exists, no adapter is registered and
                // nothing is running; it is a prompt, nothing more.
                let proposal = crate::beta_scope::LOCAL_TRAINING
                    && !live_busy
                    && datasets
                        .iter()
                        .any(|d| d.status == learning_dataset::DATASET_STATUS_READY)
                    && adapters.is_empty();
                (jobs, adapters, datasets, proposal)
            }
            None => (Vec::new(), Vec::new(), Vec::new(), false),
        }
    };
    // Learning-progress graph data: each job's decimated loss series, read
    // fresh from the job's progress.jsonl when its scratch tree exists. This
    // is a bounded read on the async worker (never the UI thread — the D1
    // law), and it never touches the vault record.
    let loss_histories = {
        let jobs_root = crate::training_job::training_jobs_root(&vault_root.display().to_string());
        let mut map = serde_json::Map::new();
        for job in &jobs {
            let series = crate::training_job::read_loss_series(&jobs_root.join(&job.job_id));
            if !series.is_empty() {
                map.insert(job.job_id.clone(), serde_json::Value::Array(series));
            }
        }
        serde_json::Value::Object(map)
    };
    Ok(serde_json::json!({
        "runtime": runtime,
        "consent": {
            "present": consent.is_some(),
            "consented_at": consent.as_ref().map(|c| c.consented_at.clone()),
            "sentence": TRAINING_WORKLOAD_CONSENT_SENTENCE,
        },
        "live_job": crate::training_job::live_job_info(),
        "poll": poll,
        "jobs": jobs,
        "adapters": adapters,
        "adapters_root": crate::training_job::adapters_root(&vault_root.display().to_string()),
        "datasets": datasets,
        "auto_tune_proposal": proposal,
        "loss_histories": loss_histories,
    }))
}

fn model_busy_check(model_state: &tauri::State<'_, crate::llama::ModelManagerState>) -> bool {
    // The conditions contract needs an honest "is a heavy model serving":
    // any live lane state counts as busy on both eval legs (the eval uses a
    // scratch manager, so a concurrently SERVING lane would poison TTFT/tok-s).
    let lane = llama::model_lane_status(model_state.inner());
    lane != "NOT_LOADED" && lane != "ERROR" && lane != "PENDING_VERIFICATION"
}

/// Start ONE training job (G1 dataset-row trigger + G3 consent + G5
/// workspace law + the 7-gate admission, measured LIVE).
#[tauri::command]
async fn learning_training_start(
    dataset_id: String,
    workspace: String,
    artifact_path: String,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    model_state: tauri::State<'_, crate::llama::ModelManagerState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    // Defect #9 start side (live-caught 2026-11-10): a training ask yields to
    // nothing the boot ladder has merely BEGUN. If an auto/manual load is
    // mid-flight here, cancelling it is honest — nothing the user depends on
    // is serving yet (a verified resident model is instead vetoed below, with
    // the path out). cancel_pending_start is the same lever the manual Stop
    // button uses and preserves future restart admission.
    model_state.cancel_pending_start();
    let artifact = gate_model_artifact_path(artifact_path.trim(), &vault_root)?;
    // Live machine measurements (the honest probe lane) BEFORE any lock.
    let device = crate::provisioning_probe::probe(&vault_root).await;
    let measured = |o: &unoone_model_admission::Observation<u64>| match o {
        unoone_model_admission::Observation::Detected(v) => Some(*v),
        _ => None,
    };
    let admission_inputs = training_admission::TrainingAdmissionInputs {
        weights_bytes: 0, // re-measured inside the orchestrator from the verified artifact
        total_ram_bytes: measured(&device.total_ram_bytes),
        available_ram_bytes: measured(&device.available_ram_bytes),
        commit_available_bytes: llama::available_commit_bytes(),
        free_vram_bytes: measured(&device.available_vram_bytes),
        usable_storage_bytes: measured(&device.usable_storage_bytes),
        workload_consent_granted: false, // verified live inside the orchestrator
    };
    // The server must not be serving (conditions contract).
    let model_busy = model_busy_check(&model_state);
    let inputs = crate::training_job::StartJobInputs {
        workspace: workspace.trim().to_string(),
        dataset_id: dataset_id.trim().to_string(),
        base_artifact_path: artifact.display().to_string(),
        admission: admission_inputs,
        serving_template: llama::get_model_config(),
        backend_id: None, // auto-resolve through the registry (Track B-1)
        model_busy,
    };
    // Preflight stays outside the vault lock. It first checks the signed
    // trainer-base shape cheaply, then performs the mandatory full runtime
    // and model digest verification before any job record or worker starts.
    // Holding those hashes under the vault lock previously froze commands.
    let pre = crate::training_job::preverify_training_start(&vault_root, &inputs)?;
    // Serialize the short training admission/spawn transaction with SmartVM
    // and model inference. SmartVM holds this exclusive gate for its bounded
    // run and checks the live training lifecycle after acquiring it; taking
    // the gate here means either side wins cleanly, with no overlap window.
    let _activity_transition = model_state
        .smartvm_activity_gate()
        .try_write_owned()
        .map_err(|_| {
            "Training is deferred while a model response, model transition, or SmartVM run is active. Retry when that work finishes.".to_string()
        })?;
    // Defect #9 TOCTOU close (live-caught 2026-11-10): the entry lane check
    // predates this multi-minute preverify (31k-entry runtime hash + 7+ GB
    // base digest), and run #6's start landed 11 s after the boot ladder
    // began loading — the gate never saw it. Re-read the lane here, the last
    // point before the job takes the machine, so a load that began inside the
    // preverify window vetoes the start too.
    if model_busy_check(&model_state) {
        return Err(crate::training_job::MODEL_BUSY_VETO.to_string());
    }
    // The vault section is seconds: manifest/rows/leakage/admission/record.
    let record = {
        let mut vault_opt = state
            .vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault_mut = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        crate::training_job::start_training_job(vault_mut, &vault_root, &inputs, &pre)?
    };
    Ok(serde_json::json!({ "job": record }))
}

/// Cancel the live job (the child is terminated; nothing registers).
#[tauri::command]
async fn learning_training_cancel(
    window: tauri::WebviewWindow,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    crate::training_job::live_job_info().ok_or("No training job is running.")?;
    crate::training_job::set_cancel_requested()?;
    Ok(serde_json::json!({ "cancelRequested": true }))
}

/// Verify an adapter artifact against its registered base (digest law) and
/// return the serving snippet; the attach itself is the renderer re-issuing
/// `start_model_server` with the returned config (the same lane, no new
/// process model). A registry entry's base pair is checked byte-exactly.
#[tauri::command]
async fn learning_adapter_attach(
    adapter_path: String,
    artifact_path: String,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    require_main(&window)?;
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let adapter_art = gate_adapter_file(std::path::Path::new(adapter_path.trim()), &vault_root)
        .map_err(|e| format!("adapter artifact not accepted: {}", e))?;
    let base_art = gate_model_artifact_path(artifact_path.trim(), &vault_root)?;
    let base_facts = model_compat::base_facts_from_artifact(&base_art)?;
    let adapter_sha = llama::ModelManager::sha256_file_runtime(&adapter_art)
        .map(|h| h.to_lowercase())
        .map_err(|e| format!("adapter digest failed: {}", e))?;
    // Hash the multi-GB model before taking the vault mutex. A slow disk read
    // must not stall chat-memory reads/writes or other vault operations.
    let entries = {
        let vault_opt = state
            .vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
        model_compat::load_adapter_entries_from_vault(&vault_root, vault)
    };
    let entry = entries
        .iter()
        .find(|e| {
            e.adapter_sha256.eq_ignore_ascii_case(&adapter_sha)
                && e.base_sha256.eq_ignore_ascii_case(&base_facts.base_sha256)
        })
        .ok_or(
            "this adapter/base digest pair is not a REGISTERED learning adapter in this vault; attaching unknown, retired, or differently bound files is refused",
        )?;
    model_compat::compat_check(&base_facts.base_sha256, entry)?;
    // Honest attachment contract: the adapter rides the serving config.
    let mut config = llama::get_model_config();
    config.model_path = base_art.display().to_string();
    config.lora_adapter_path = Some(adapter_art.display().to_string());
    config.lora_adapter_sha256 = Some(adapter_sha);
    config.lora_base_sha256 = Some(base_facts.base_sha256);
    Ok(serde_json::json!({
        "attached": true,
        "note": "Deletion of a registry entry never erases the weights; the adapter stays on disk until the owner deletes the file.",
        "config": config,
    }))
}

/// Adapter-file scope for the attach lane: a .gguf LoRA artifact inside
/// this vault's LEARNING/adapters tree (the orchestrator's adapters root),
/// nothing else.
fn gate_adapter_file(
    path: &std::path::Path,
    vault_root: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let ok = path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.to_lowercase().ends_with(".gguf"))
        .unwrap_or(false);
    if !ok {
        return Err("only a .gguf LoRA artifact can be attached".into());
    }
    if !path.is_absolute() {
        return Err("adapter path must be absolute".into());
    }
    let adapter = path
        .canonicalize()
        .map_err(|_| "adapter file is missing or cannot be resolved".to_owned())?;
    let adapters_root = crate::training_job::adapters_root(&vault_root.display().to_string())
        .canonicalize()
        .map_err(|_| "this vault has no canonical LEARNING/adapters directory".to_owned())?;
    if !adapter.is_file() || !adapter.starts_with(&adapters_root) {
        return Err(
            "adapter must be a regular .gguf file inside this vault's LEARNING/adapters directory"
                .into(),
        );
    }
    Ok(adapter)
}

/// Recheck adapter authority at the serving boundary. The renderer can only
/// request an adapter by path and digest; the vault registry, exact base
/// artifact identity, and canonical adapters directory remain authoritative.
pub(crate) fn validate_adapter_serving_config(
    config: &llama::ModelConfig,
    vault_root: &str,
    state: &DesktopVaultState,
) -> Result<(), String> {
    let (Some(adapter_path), Some(adapter_sha), Some(base_sha)) = (
        config.lora_adapter_path.as_deref(),
        config.lora_adapter_sha256.as_deref(),
        config.lora_base_sha256.as_deref(),
    ) else {
        if config.lora_adapter_path.is_some()
            || config.lora_adapter_sha256.is_some()
            || config.lora_base_sha256.is_some()
        {
            return Err("LoRA serving config must include adapter path, adapter SHA-256, and base SHA-256 together".into());
        }
        return Ok(());
    };

    let requested_root = std::path::Path::new(vault_root)
        .canonicalize()
        .map_err(|_| "the selected UnoOne vault root could not be verified".to_owned())?;
    let state_root_text = state
        .vault_root
        .lock()
        .map_err(|_| "Vault-root lock error".to_owned())?
        .clone();
    let state_root = std::path::Path::new(&state_root_text)
        .canonicalize()
        .map_err(|_| "the unlocked UnoOne vault root could not be verified".to_owned())?;
    if requested_root != state_root {
        return Err(
            "LoRA adapter belongs to a different vault than the active serving request".into(),
        );
    }

    let adapter = gate_adapter_file(std::path::Path::new(adapter_path), &requested_root)?;
    let actual_adapter_sha = llama::ModelManager::sha256_file_runtime(&adapter)
        .map_err(|_| "LoRA adapter digest could not be verified".to_owned())?;
    if !actual_adapter_sha.eq_ignore_ascii_case(adapter_sha) {
        return Err(
            "LoRA adapter file changed after attachment; re-attach the registered artifact".into(),
        );
    }

    let actual_base_sha = match llama::ModelManager::read_manifest_model_hash(
        &requested_root.display().to_string(),
        &config.model_path,
    ) {
        Some(sha) => sha.to_lowercase(),
        None => llama::ModelManager::sha256_file_runtime(std::path::Path::new(&config.model_path))
            .map_err(|_| "the selected base model digest could not be verified".to_owned())?,
    };
    if !actual_base_sha.eq_ignore_ascii_case(base_sha) {
        return Err("The selected base model no longer matches the digest this adapter was evaluated against".into());
    }

    let vault_guard = state
        .vault
        .lock()
        .map_err(|_| "Vault lock error".to_owned())?;
    let vault = vault_guard
        .as_ref()
        .ok_or("Unlock the vault before serving a learned adapter")?;
    let entry = model_compat::load_adapter_entries_from_vault(&requested_root, vault)
        .into_iter()
        .find(|entry| {
            entry
                .adapter_sha256
                .eq_ignore_ascii_case(&actual_adapter_sha)
                && entry.base_sha256.eq_ignore_ascii_case(&actual_base_sha)
        })
        .ok_or("This adapter/base digest pair is no longer registered in the active vault")?;
    model_compat::compat_check(&actual_base_sha, &entry)?;
    Ok(())
}

#[cfg(test)]
mod main_window_close_behavior_tests {
    use super::*;

    #[test]
    fn unlocked_close_hides_to_tray_for_background_assistant() {
        assert_eq!(
            main_window_close_behavior(true),
            MainWindowCloseBehavior::HideToTray
        );
    }

    #[test]
    fn locked_close_exits_so_the_next_launch_is_fresh() {
        assert_eq!(
            main_window_close_behavior(false),
            MainWindowCloseBehavior::Exit
        );
    }
}

#[cfg(test)]
mod adapter_serving_tests {
    use super::*;

    fn vault_state(root: &std::path::Path, vault: Option<Vault>) -> DesktopVaultState {
        DesktopVaultState {
            vault: Arc::new(Mutex::new(vault)),
            lock_epoch: AtomicU64::new(0),
            unlocked: Mutex::new(true),
            vault_id: Mutex::new("test-vault".to_owned()),
            vault_root: Arc::new(Mutex::new(root.display().to_string())),
        }
    }

    #[test]
    fn plain_model_config_has_no_adapter_authority_and_partial_binding_refuses() {
        let temp = tempfile::tempdir().expect("temp dir");
        let state = vault_state(temp.path(), None);
        let plain = llama::ModelConfig::default();
        assert!(validate_adapter_serving_config(&plain, "unused", &state).is_ok());

        let partial = llama::ModelConfig {
            lora_adapter_path: Some("adapter.gguf".into()),
            ..Default::default()
        };
        assert!(validate_adapter_serving_config(&partial, "unused", &state)
            .unwrap_err()
            .contains("must include adapter path"));
    }

    #[test]
    fn serving_revalidates_vault_path_registry_and_both_digests() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().join("UNOONE");
        let adapters = crate::training_job::adapters_root(&root.display().to_string());
        std::fs::create_dir_all(&adapters).expect("adapters dir");
        let models = root.join("MODELS");
        std::fs::create_dir_all(&models).expect("models dir");
        let base_path = models.join("base.gguf");
        let adapter_path = adapters.join("learned.gguf");
        std::fs::write(&base_path, b"test base model bytes").expect("base bytes");
        std::fs::write(&adapter_path, b"test adapter bytes").expect("adapter bytes");

        Vault::create(&root, b"adapter-serving-test-password").expect("create vault");
        let mut vault = Vault::open(&root).expect("open vault");
        vault
            .unlock(b"adapter-serving-test-password")
            .expect("unlock vault");
        let base_sha = llama::ModelManager::sha256_file_runtime(&base_path).expect("base digest");
        let adapter_sha =
            llama::ModelManager::sha256_file_runtime(&adapter_path).expect("adapter digest");
        let entry = model_compat::adapter_entry_new(
            &adapter_sha,
            &base_sha,
            Some("test adapter".into()),
            crate::learning_corrections::WORKSPACE_PERSONAL,
        )
        .expect("adapter registry entry");
        model_compat::save_adapter_entry_to_vault(&mut vault, &root, &entry)
            .expect("save registry entry");

        let state = vault_state(&root, Some(vault));
        let config = llama::ModelConfig {
            model_path: base_path.display().to_string(),
            lora_adapter_path: Some(adapter_path.display().to_string()),
            lora_adapter_sha256: Some(adapter_sha.clone()),
            lora_base_sha256: Some(base_sha),
            ..Default::default()
        };
        assert!(
            validate_adapter_serving_config(&config, &root.display().to_string(), &state).is_ok()
        );

        std::fs::write(&adapter_path, b"tampered adapter bytes").expect("tamper adapter");
        assert!(
            validate_adapter_serving_config(&config, &root.display().to_string(), &state)
                .unwrap_err()
                .contains("changed after attachment")
        );
    }

    #[test]
    fn adapter_files_outside_the_vault_adapters_root_are_refused() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().join("UNOONE");
        let adapters = crate::training_job::adapters_root(&root.display().to_string());
        std::fs::create_dir_all(&adapters).expect("adapters dir");
        let outside = temp.path().join("outside.gguf");
        std::fs::write(&outside, b"not a registered adapter").expect("outside file");
        assert!(gate_adapter_file(&outside, &root)
            .unwrap_err()
            .contains("inside this vault"));
    }
}

/// Recall ONE thread's turns, oldest first, for thread switching. Requires
/// the vault to be unlocked; tombstoned threads/turns return [].
#[tauri::command]
async fn chat_recall_thread(
    thread_id: String,
    limit: Option<u32>,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let limit = limit.unwrap_or(200) as usize;
    tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_ref().ok_or("Vault is not unlocked")?;
        let turns = chat_memory::recall_thread_turns(&vault_root, vault, &thread_id, limit);
        Ok(serde_json::json!({ "turns": turns }))
    })
    .await
    .map_err(|e| format!("Chat recall worker failed: {}", e))?
}
/// Delete one chat thread: the thread record and its turns are tombstoned
/// (deletion sticks across hosts per the vault discipline). Returns the
/// number of turns removed from the thread. The tombstone write runs on a
/// blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn chat_delete_thread(
    thread_id: String,
    state: tauri::State<'_, DesktopVaultState>,
) -> Result<serde_json::Value, String> {
    let vault = state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt.as_mut().ok_or("Vault is not unlocked")?;
        let deleted_turns = chat_memory::delete_chat_thread(&vault_root, vault, &thread_id)?;
        Ok(serde_json::json!({ "deleted_turns": deleted_turns }))
    })
    .await
    .map_err(|e| format!("Chat delete worker failed: {}", e))?
}
/// Register a user-selected GGUF file or folder for SmartDeploy discovery.
/// Local installs offer a private copy. Linked models keep their original paths.
#[tauri::command]
async fn register_user_model(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    path: String,
    copy_to_vault: Option<bool>,
) -> Result<Vec<llama::ModelInfo>, String> {
    require_main(&window)?;
    if copy_to_vault == Some(true) {
        return cpu_setup::gemma::import_selected(&app, &window, path).await;
    }
    if !state.is_unlocked_mirror() {
        return Err("Unlock the vault to add a model.".to_string());
    }
    let vault_root = state
        .vault_root
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();
    llama::register_user_models(&vault_root, &path)
}

/// Device check for the local-model lane: available only in the main UI.
/// Inventory follows the ACTIVE root (connected package or local install),
/// never a stale copy (2026-11-09 live-caught). The 26B entry comes only
/// from the package manifest.
#[tauri::command]
async fn get_model_setup_assessment(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    startup: tauri::State<'_, startup::StartupCoordinator>,
    model_state: tauri::State<'_, llama::ModelManagerState>,
) -> Result<provisioning::SetupAssessment, String> {
    require_main(&window)?;
    // The "Local models on this machine" lane must report the root this session
    // actually serves from — the detected package when one is connected, the
    // local installation otherwise. Inventorying the app-data local-install root
    // unconditionally claimed every package model was "Not present on disk ·
    // Not loadable" while the same package was loaded and serving (live-caught
    // 2026-11-09); it also hid the 26B entry that only the package manifest
    // declares. Inventory follows the active root, never a stale copy.
    let root = if startup.is_local() {
        local_roots(&app)?.0
    } else {
        startup
            .connected_root()
            .or_else(|| startup.last_connected_root())
            .map(verbatim_host_root)
            .ok_or("No package root detected yet — connect the package first")?
    };
    let mut assessment = provisioning::assessment(&root).await;
    // The available-RAM decision is for a fresh load. Once the current model
    // is serving, that same RAM is already occupied; expose the verified
    // active identity separately so the Hardware page cannot label the
    // resident model as though it had failed to load.
    let active_path = if matches!(
        llama::model_lane_status(&model_state).as_str(),
        "LOADED" | "GENERATING"
    ) {
        model_state.start_report.try_lock().ok().and_then(|report| {
            report.as_ref().map(|report| {
                if report.started_model_path.is_empty() {
                    report.started_config.model_path.clone()
                } else {
                    report.started_model_path.clone()
                }
            })
        })
    } else {
        None
    };
    provisioning::mark_active_model(&mut assessment, active_path.as_deref());
    Ok(assessment)
}

/// Manifest-listed model paths use `/` separators. Under a Windows verbatim
/// (`\\?\…`) package root those literals are not path separators — the package
/// is announced as `\\?\C:\…` — so a joined `is_file()` check would fail for a
/// file that exists. Presenting the plain host path keeps the semantics of
/// normal root-relative joins; a non-verbatim path is returned unchanged.
fn verbatim_host_root(root: std::path::PathBuf) -> std::path::PathBuf {
    let s = root.as_os_str().to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return std::path::PathBuf::from(format!(r"\\{rest}"));
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) => std::path::PathBuf::from(rest),
        None => root,
    }
}

/// Gate for the local-model setup lane: main-UI-only, the vault must be
/// unlocked, and shipping admission is required. The vault check runs on
/// a blocking worker (wedge cure 2026-11-13).
#[tauri::command]
async fn begin_local_model_setup(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: tauri::State<'_, DesktopVaultState>,
    startup: tauri::State<'_, startup::StartupCoordinator>,
) -> Result<String, String> {
    require_main(&window)?;
    // The vault check runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    let vault_arc = state.vault.clone();
    let is_local = startup.is_local();
    let unlocked = tauri::async_runtime::spawn_blocking(move || {
        vault_arc.lock().map(|live| live.is_some()).unwrap_or(false)
    })
    .await
    .unwrap_or(false);
    if !unlocked || !is_local {
        return Err("Unlock the selected local vault before model setup".into());
    }
    deploy::setup(app, epoch).await
}

/// Revoke the approved model-catalog download policy for this machine
/// (main-UI-only gate against the startup coordinator).
#[tauri::command]
async fn revoke_local_model_download_policy(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<(), String> {
    require_main(&window)?;
    deploy::interrupt();
    if deploy::active() {
        app.state::<llama::ModelManagerState>()
            .interrupt_candidate();
    }
    let epoch = app
        .state::<DesktopVaultState>()
        .lock_epoch
        .load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        let startup = app.state::<startup::StartupCoordinator>();
        let (root, _) = local_roots(&app)?;
        let live = state.vault.lock().map_err(|_| "Vault state unavailable")?;
        if state.lock_epoch.load(Ordering::SeqCst) != epoch
            || !startup.is_local()
            || !live
                .as_ref()
                .is_some_and(|v| v.is_unlocked() && v.vault_root() == root.as_path())
        {
            return Err("Unlock the selected local vault before changing download policy".into());
        }
        startup.require_selected_root(&root)?;
        provisioning::LocalConsentStore::open(&root)?.revoke()
    })
    .await
    .map_err(|_| "Policy revocation worker failed".to_owned())?
}

// detect_usb_speed was REMOVED (owner 2026-11-11: "we dont use pendrive so it
// should not detect"). It spawned a WMI PowerShell query on every
// hardware-profile boot and, on a miss, swept removable drives for a UNOONE
// vault purely to label "USB 3.0+". No pendrive detection runs anywhere.

#[tauri::command]
async fn get_vault_status(app: tauri::AppHandle) -> Result<VaultStatus, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<DesktopVaultState>();
        let epoch = state.lock_epoch.load(Ordering::SeqCst);
        let snapshot = get_vault_status_blocking(&state)?;
        if state.lock_epoch.load(Ordering::SeqCst) != epoch {
            return Err("Vault changed while checking status".to_owned());
        }
        Ok(snapshot)
    })
    .await
    .map_err(|_| "Vault status worker failed".to_owned())?
}

fn get_vault_status_blocking(state: &DesktopVaultState) -> Result<VaultStatus, String> {
    // Snapshot mirrors without holding them across filesystem work or another
    // mirror lock (unlock publishes them under the authority mutex).
    let vault_root = state
        .vault_root
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();
    let unlocked = *state
        .unlocked
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?;
    let vault_id = state
        .vault_id
        .lock()
        .map_err(|e| format!("State lock error: {}", e))?
        .clone();

    if vault_root.is_empty() {
        return Ok(VaultStatus {
            is_connected: false,
            is_unlocked: false,
            vault_id: String::new(),
            profile_name: String::new(),
            used_space_gb: 0.0,
            total_space_gb: 0.0,
        });
    }

    // Calculate real disk usage. Launcher-hang cure (2026-11-11, D1): this
    // command was SYNC and polled by the UI; `dir_size` is a recursive walk of
    // the whole vault/package root, so every poll froze the event loop in the
    // measured `ReadDir::next -> Path::is_dir -> metadata` chain (dumps
    // A2-A4: 20-80 s recurring, minutes under disk contention). The walk now
    // lives on a background tracker spawned by `install_unlocked`
    // (`spawn_vault_usage_tracker`); this reports the last computed snapshot.
    let vault_path = std::path::Path::new(&*vault_root);
    let used_space_bytes = VAULT_USED_BYTES.load(Ordering::Relaxed);
    let used_space_gb = used_space_bytes as f64 / (1024.0 * 1024.0 * 1024.0);

    // Get total disk space for the drive that hosts the vault. Primary
    // (2026-10-16, W3): GetDiskFreeSpaceExW resolves the VAULT's own volume —
    // sys_info::disk_info() reports the CWD volume and returned a 1 GB figure
    // on a vault living on a USB drive, making the UI show "2050% used".
    // Fallback: the legacy sys_info figure so the dial keeps some reference
    // if the volume query fails outright.
    let total_space_gb = volume_free_total(vault_path)
        .map(|(_free, total)| total as f64 / (1024.0 * 1024.0 * 1024.0))
        .or_else(|| {
            sys_info::disk_info()
                .ok()
                .map(|d| d.total as f64 / (1024.0 * 1024.0 * 1024.0))
        })
        .unwrap_or(0.0);

    // Profile name: read from vault identity if unlocked, otherwise empty
    let profile_name = if unlocked {
        // Try to read profile name from the vault's identity directory
        let profile_path = std::path::PathBuf::from(&*vault_root)
            .join("VAULT")
            .join("identity")
            .join("profile.txt");
        std::fs::read_to_string(&profile_path)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };

    Ok(VaultStatus {
        is_connected: true,
        is_unlocked: unlocked,
        vault_id: vault_id.clone(),
        profile_name,
        used_space_gb: (used_space_gb * 10.0).round() / 10.0,
        total_space_gb: (total_space_gb * 10.0).round() / 10.0,
    })
}

/// Recursively compute directory size in bytes
fn dir_size(path: &std::path::Path) -> Result<u64, String> {
    let mut total: u64 = 0;
    if path.is_dir() {
        if let Ok(entries) = std::fs::read_dir(path) {
            for entry in entries.flatten() {
                let entry_path = entry.path();
                if entry_path.is_dir() {
                    total += dir_size(&entry_path)?;
                } else if let Ok(metadata) = entry.metadata() {
                    total += metadata.len();
                }
            }
        }
    }
    Ok(total)
}

/// Launcher-hang cure (2026-11-11, D1): last-computed vault usage snapshot.
/// Written ONLY by `spawn_vault_usage_tracker` on its own thread; read by the
/// worker-backed `get_vault_status` command so the UI dial never walks the tree on the
/// event-loop thread.
static VAULT_USED_BYTES: AtomicU64 = AtomicU64::new(0);
static USAGE_TRACKER_RUNNING: AtomicBool = AtomicBool::new(false);

/// Background usage tracker for the `get_vault_status` dial. Spawned by
/// `install_unlocked` on every unlock; a previous instance exits on its own
/// once the vault has been locked for several consecutive cycles, so each
/// unlock takes over the walk on its own thread. Refresh cadence (~30 s) is
/// coarse on purpose: the walk can span a multi-GB package under disk
/// contention, and it must never run on the main thread (the D1 wedge).
fn spawn_vault_usage_tracker(app: tauri::AppHandle) {
    if USAGE_TRACKER_RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("vault-usage".to_string())
        .spawn(move || {
            let miss_limit = 6;
            let mut locked_misses = 0u32;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                let unlocked = app
                    .state::<DesktopVaultState>()
                    .unlocked
                    .lock()
                    .map(|value| *value)
                    .unwrap_or(false);
                if !unlocked {
                    locked_misses += 1;
                    if locked_misses >= miss_limit {
                        break;
                    }
                    continue;
                }
                locked_misses = 0;
                let root = app
                    .state::<DesktopVaultState>()
                    .vault_root
                    .lock()
                    .map(|value| value.clone())
                    .unwrap_or_default();
                if root.is_empty() {
                    continue;
                }
                let size = dir_size(std::path::Path::new(&root)).unwrap_or(0);
                VAULT_USED_BYTES.store(size, Ordering::Relaxed);
                crate::boot_trace::mark_detail(
                    "vault usage tracker",
                    &format!("snapshot={}", size),
                );
                std::thread::sleep(std::time::Duration::from_secs(25));
            }
            USAGE_TRACKER_RUNNING.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        USAGE_TRACKER_RUNNING.store(false, Ordering::SeqCst);
    }
}

/// Volume capacity for the drive that hosts `path`: (free_bytes, total_bytes).
/// Honesty fix (2026-10-16, W3): `sys_info::disk_info()` reports the CWD
/// volume — on a vault living elsewhere (USB drive) that returned a 1 GB
/// figure while the vault's own usage read tens of GB, so the UI showed
/// "2050%" used. GetDiskFreeSpaceExW resolves the actual volume of the vault
/// path.
#[cfg(windows)]
fn volume_free_total(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut available: u64 = 0;
    let mut total: u64 = 0;
    let mut free_extra: u64 = 0;
    let ok =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut available, &mut total, &mut free_extra) };
    if ok == 0 {
        return None;
    }
    Some((free_extra, total))
}

#[cfg(not(windows))]
fn volume_free_total(_path: &std::path::Path) -> Option<(u64, u64)> {
    None
}

/// Get the app version from Cargo.toml
#[tauri::command]
fn get_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Settings stored in VAULT/config/settings.json
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct AppSettings {
    #[serde(default = "default_security_level")]
    security_level: String,
    #[serde(default = "default_auto_lock_minutes")]
    auto_lock_minutes: u32,
    #[serde(default = "default_model_name")]
    model_name: String,
    #[serde(default = "default_temperature")]
    temperature: f32,
    #[serde(default = "default_max_tokens")]
    max_tokens: u32,
    #[serde(default = "default_context_size")]
    context_size: u32,
    #[serde(default = "default_gpu_layers")]
    gpu_layers: u32,
}

fn default_security_level() -> String {
    "STANDARD".to_string()
}
fn default_auto_lock_minutes() -> u32 {
    5
}
fn default_model_name() -> String {
    "gemma-4-12b".to_string()
}
fn default_temperature() -> f32 {
    0.7
}
fn default_max_tokens() -> u32 {
    4096
}
fn default_context_size() -> u32 {
    8192
}
fn default_gpu_layers() -> u32 {
    0
}

impl Default for AppSettings {
    fn default() -> Self {
        AppSettings {
            security_level: default_security_level(),
            auto_lock_minutes: default_auto_lock_minutes(),
            model_name: default_model_name(),
            temperature: default_temperature(),
            max_tokens: default_max_tokens(),
            context_size: default_context_size(),
            gpu_layers: default_gpu_layers(),
        }
    }
}

impl AppSettings {
    /// Per-field tolerant load (2026-10-15): one wrong-typed key in
    /// settings.json no longer reverts the WHOLE document to defaults —
    /// only that field falls back, so a corrupt auto-lock entry does not
    /// silently wipe a real 120-minute lock back to 5 minutes.
    fn merge_tolerant(mut self, raw: &serde_json::Value) -> Self {
        let obj = match raw.as_object() {
            Some(o) => o,
            None => return self, // not an object (e.g. a bare list) — all defaults
        };
        let num = |key: &str, fallback: u32| -> u32 {
            match obj.get(key) {
                Some(serde_json::Value::Number(n)) => n
                    .as_u64()
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or(fallback),
                // numbers kept as strings are still honored
                Some(serde_json::Value::String(s)) => s.trim().parse::<u32>().unwrap_or(fallback),
                _ => fallback,
            }
        };
        self.security_level = obj
            .get("security_level")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or(self.security_level.clone());
        self.auto_lock_minutes = num("auto_lock_minutes", self.auto_lock_minutes);
        self.model_name = obj
            .get("model_name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.model_name.clone());
        self.temperature = obj
            .get("temperature")
            .and_then(|v| v.as_f64())
            .map(|f| f as f32)
            .unwrap_or(self.temperature);
        self.max_tokens = num("max_tokens", self.max_tokens);
        self.context_size = num("context_size", self.context_size);
        self.gpu_layers = num("gpu_layers", self.gpu_layers);
        self
    }
}

/// Persist app settings to VAULT/config/settings.json
#[tauri::command]
fn set_settings(settings: AppSettings, vault_root: String) -> Result<String, String> {
    let config_dir = std::path::PathBuf::from(&vault_root)
        .join("VAULT")
        .join("config");
    std::fs::create_dir_all(&config_dir)
        .map_err(|e| format!("Failed to create config dir: {}", e))?;

    let config_path = config_dir.join("settings.json");
    let json = serde_json::to_string_pretty(&settings)
        .map_err(|e| format!("Failed to serialize settings: {}", e))?;
    std::fs::write(&config_path, json).map_err(|e| format!("Failed to write settings: {}", e))?;

    Ok("Settings saved".to_string())
}

/// Load app settings from VAULT/config/settings.json. Per-field tolerant
/// (2026-10-15): a wrong-typed field falls back to ITS OWN default so one
/// corrupt key never silently reverts the whole document.
#[tauri::command]
fn get_settings(vault_root: String) -> AppSettings {
    let config_path = std::path::PathBuf::from(&vault_root)
        .join("VAULT")
        .join("config")
        .join("settings.json");

    if config_path.exists() {
        if let Ok(content) = std::fs::read_to_string(&config_path) {
            if let Ok(raw) = serde_json::from_str::<serde_json::Value>(&content) {
                return AppSettings::default().merge_tolerant(&raw);
            }
        }
    }

    AppSettings::default()
}

/// Accessibility settings stored in VAULT/config/accessibility.json
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct AccessibilitySettings {
    #[serde(default)]
    high_contrast: bool,
    #[serde(default)]
    reduced_motion: bool,
    #[serde(default = "default_font_scale")]
    font_scale: f32,
    #[serde(default = "default_stt_language")]
    stt_language: String,
    #[serde(default = "default_tts_language")]
    tts_language: String,
}

fn default_font_scale() -> f32 {
    1.0
}
fn default_stt_language() -> String {
    "en".to_string()
}
fn default_tts_language() -> String {
    "en".to_string()
}

impl Default for AccessibilitySettings {
    fn default() -> Self {
        AccessibilitySettings {
            high_contrast: false,
            reduced_motion: false,
            font_scale: 1.0,
            stt_language: "en".to_string(),
            tts_language: "en".to_string(),
        }
    }
}

impl AccessibilitySettings {
    /// Per-field tolerant load (2026-10-15), same rule as AppSettings.
    fn merge_tolerant(mut self, raw: &serde_json::Value) -> Self {
        let obj = match raw.as_object() {
            Some(o) => o,
            None => return self,
        };
        self.high_contrast = obj
            .get("high_contrast")
            .and_then(|v| v.as_bool())
            .unwrap_or(self.high_contrast);
        self.reduced_motion = obj
            .get("reduced_motion")
            .and_then(|v| v.as_bool())
            .unwrap_or(self.reduced_motion);
        self.font_scale = obj
            .get("font_scale")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
            })
            .map(|f| f as f32)
            .unwrap_or(self.font_scale);
        self.stt_language = obj
            .get("stt_language")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.stt_language.clone());
        self.tts_language = obj
            .get("tts_language")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.tts_language.clone());
        self
    }
}

/// Persist accessibility settings to VAULT/config/accessibility.json
#[tauri::command]
fn set_accessibility_status(
    settings: AccessibilitySettings,
    vault_root: String,
) -> Result<String, String> {
    let config_dir = std::path::PathBuf::from(&vault_root)
        .join("VAULT")
        .join("config");
    std::fs::create_dir_all(&config_dir)
        .map_err(|e| format!("Failed to create config dir: {}", e))?;

    let config_path = config_dir.join("accessibility.json");
    let json = serde_json::to_string_pretty(&settings)
        .map_err(|e| format!("Failed to serialize accessibility settings: {}", e))?;
    std::fs::write(&config_path, json)
        .map_err(|e| format!("Failed to write accessibility settings: {}", e))?;

    Ok("Accessibility settings saved".to_string())
}

/// Load accessibility settings from VAULT/config/accessibility.json
#[tauri::command]
fn get_accessibility_settings(vault_root: String) -> AccessibilitySettings {
    let config_path = std::path::PathBuf::from(&vault_root)
        .join("VAULT")
        .join("config")
        .join("accessibility.json");

    if config_path.exists() {
        if let Ok(content) = std::fs::read_to_string(&config_path) {
            if let Ok(raw) = serde_json::from_str::<serde_json::Value>(&content) {
                return AccessibilitySettings::default().merge_tolerant(&raw);
            }
        }
    }

    AccessibilitySettings::default()
}

/// Vault domain counts for the vault overview
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct VaultDomainCounts {
    memories: u32,
    chats: u32,
    recordings: u32,
    documents: u32,
    settings: u32,
    audit: u32,
}

/// Vault domain counts for the vault overview (2026-10-16 honesty fix, W10):
/// the encrypted vault stores EVERYTHING under VAULT/records/*.enc.json, so the
/// legacy plaintext VAULT/memory|chats|… directories are empty here and the old
/// directory-count implementation reported "0 items" for real data
/// (owner-confirmed). Counts now come from the plaintext-indexable record
/// ENVELOPES (`documents::scan_record_metadata` — no vault unlock required):
///   chats      = Conversation (thread) + Message (turn) records
///   memories   = Memory records
///   recordings = Recording records
///   documents  = Document records
///   settings   = Preference records
///   audit      = AuditRecord records
/// Tombstoned records never count — a deletion must stick here too. Other
/// record kinds (Task, ToolResult, ContextSnapshot, …) belong to other pages,
/// not this overview. When the records dir is ABSENT entirely (legacy
/// plaintext vault layout) the old per-directory file counts are the honest
/// answer and are used as the fallback.
fn vault_domain_counts_impl(vault_root: &std::path::Path) -> VaultDomainCounts {
    let entries = documents::scan_record_metadata(vault_root);
    if !entries.is_empty() {
        let mut counts = VaultDomainCounts {
            memories: 0,
            chats: 0,
            recordings: 0,
            documents: 0,
            settings: 0,
            audit: 0,
        };
        for entry in entries {
            if entry.tombstone {
                continue;
            }
            match entry.record_type {
                RecordType::Conversation | RecordType::Message => counts.chats += 1,
                RecordType::Memory => counts.memories += 1,
                RecordType::Recording => counts.recordings += 1,
                RecordType::Document => counts.documents += 1,
                RecordType::Preference => counts.settings += 1,
                RecordType::AuditRecord => counts.audit += 1,
                _ => {}
            }
        }
        return counts;
    }

    // Fallback: legacy plaintext layout.
    let vault_path = vault_root.join("VAULT");

    fn count_files(dir: &std::path::Path) -> u32 {
        if !dir.exists() {
            return 0;
        }
        std::fs::read_dir(dir)
            .map(|entries| entries.count() as u32)
            .unwrap_or(0)
    }

    VaultDomainCounts {
        memories: count_files(&vault_path.join("memory")),
        chats: count_files(&vault_path.join("chats")),
        recordings: count_files(&vault_path.join("recordings")),
        documents: count_files(&vault_path.join("documents")),
        settings: count_files(&vault_path.join("config")),
        audit: count_files(&vault_path.join("audit")),
    }
}

/// Get per-domain item counts for the vault
#[tauri::command]
async fn get_vault_domain_counts(vault_root: String) -> Result<VaultDomainCounts, String> {
    // The overview scan walks every record envelope (`scan_record_metadata`)
    // and must never run a full-vault filesystem read on the UI thread
    // (wedge snapshot 2026-11-13, boot 8: a synchronous record scan on the
    // main thread). The blocking worker keeps the pump pumping.
    tauri::async_runtime::spawn_blocking(move || {
        Ok(vault_domain_counts_impl(&std::path::PathBuf::from(
            &vault_root,
        )))
    })
    .await
    .map_err(|e| format!("Vault counts worker failed: {}", e))?
}

/// Wave 3: migrate plaintext VAULT/documents + VAULT/memory into encrypted
/// records (verified read-back before any deletion; idempotent marker).
#[tauri::command]
async fn migrate_plaintext_documents_to_vault(
    vault_state: tauri::State<'_, DesktopVaultState>,
) -> Result<document_migration::MigrationReport, String> {
    // The vault work runs on a blocking worker: no vault-mutex
    // acquisition on the UI thread (wedge cure 2026-11-13).
    let vault_arc = vault_state.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt
            .as_mut()
            .ok_or("Vault is locked — unlock before migrating plaintext.")?;
        let vault_root = vault.vault_root().to_path_buf();
        document_migration::migrate(vault, &vault_root)
    })
    .await
    .map_err(|e| format!("Document migration worker failed: {e}"))?
}
