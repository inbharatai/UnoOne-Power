//! P4 sidecar form factor (roadmap 2026-11-13): the Windows analog of
//! "Double Tap" — a global hotkey that asks the local model for a REPLY
//! DRAFT from the clipboard / front-window context, written back into the
//! clipboard. Draft-only, unsent, always: the owner pastes, reviews, and
//! sends with their own hand. Nothing in this lane sends anything, touches
//! another app's input focus, or grants tools — the model gets the context
//! text and returns text.
//!
//! Composition is honest: the prompt carries ONLY the owner's own material
//! — the clipboard text, the front window's title (a bounded, title-class
//! fact the computer lane already uses), the owner's profile facts and the
//! owner's writing-style snapshot (both vault records). No other app's
//! window text is read. When the vault is locked the lane says so; when the
//! model is not started it says so. The FE surfaces the result as a
//! "draft copied" chip — the popup listens for `unoone-draft-ready`.
//!
//! `Ctrl+Alt+D` is registered from a dedicated thread (RegisterHotKey on a
//! plain message loop — no hidden window needed for a hotkey-only loop).
//! If another app already holds that chord, the registration reports the
//! failure honestly and the chord simply never fires; the same pipeline is
//! also exposed as the `assistant_draft_from_clipboard` command so the
//! companion card can drive it with one click (and the FE battery can
//! prove the chip).
//!
//! The trust boundary is `build_draft_prompt` — pure and unit-tested.

/// Result of one draft pass — everything in it is measured, never invented.
#[derive(Debug)]
pub struct DraftOutcome {
    pub draft_chars: usize,
    pub model_id: Option<String>,
    pub front_title: Option<String>,
    pub context_note: Option<String>,
}

pub(crate) type DraftResult = Result<DraftOutcome, String>;

const CLIPBOARD_TASK_CLIP: usize = 2_400;
const DRAFT_ANSWER_CLIP: usize = 1_600;
const STYLE_SAMPLE_CLIP: usize = 240;
const STYLE_SAMPLE_MAX: usize = 3;
const FACT_CLIP: usize = 160;
const FRONT_TITLE_CLIP: usize = 140;

/// Clip Unicode-safe (code points, never raw bytes — the same rule the
/// backend `assistant::clip` enforces; byte truncation panicked live on
/// multi-byte scripts).
pub(crate) fn clip_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

#[derive(Debug, Clone)]
pub(crate) struct DraftContext {
    pub clipboard: String,
    pub front_title: Option<String>,
    pub style_samples: Vec<String>,
    pub facts: Vec<String>,
}

impl DraftContext {
    #[cfg(test)]
    pub(crate) fn bare(clipboard: &str) -> Self {
        Self {
            clipboard: clipboard.to_string(),
            front_title: None,
            style_samples: Vec::new(),
            facts: Vec::new(),
        }
    }
}

/// Prompt/parameter assembly for the draft lane, kept pure so it is unit
/// testable without a model server.
pub struct DraftPrompt {
    pub system_prompt: String,
    pub user_prompt: String,
    pub max_tokens: u32,
    pub temperature: f32,
}

/// The draft ask, assembled from the owner's own material only. The system
/// prompt says what the lane is: a reply-draft writer, never a sender.
pub(crate) fn build_draft_prompt(context: &DraftContext) -> DraftPrompt {
    let mut facts = String::new();
    let shown = context.facts.iter().take(5).collect::<Vec<_>>();
    if !shown.is_empty() {
        facts.push_str(
            "Facts you may rely on about the owner (do not contradict them, do not add others):\n",
        );
        for fact in shown {
            facts.push_str(&format!("- {}\n", clip_chars(fact, FACT_CLIP)));
        }
    }
    let mut style = String::new();
    let samples = context
        .style_samples
        .iter()
        .take(STYLE_SAMPLE_MAX)
        .collect::<Vec<_>>();
    if !samples.is_empty() {
        style.push_str(
            "Write like the owner's own past messages (match the tone, not the topic):\n",
        );
        for sample in samples {
            style.push_str(&format!("“{}”\n", clip_chars(sample, STYLE_SAMPLE_CLIP)));
        }
    }
    let front = context
        .front_title
        .as_deref()
        .map(|t| {
            format!(
                "Front window title (context only — do not address it): {}\n",
                clip_chars(t, FRONT_TITLE_CLIP)
            )
        })
        .unwrap_or_default();
    let system_prompt = "You draft ONE reply in the owner's voice for them to review, edit and send themselves. \
Use only the owner's material below — never invent facts about the owner, never invent names or promises. \
Output ONLY the draft reply text: no headings, no explanations, no meta-commentary, no placeholders like [Name]. \
Keep it short, natural and ready to paste and send."
        .to_string();
    let user_prompt = format!(
        "{front}{facts}{style}\nThe owner's text to reply to:\n\n{}\n\nDraft the reply now.",
        clip_chars(context.clipboard.trim(), CLIPBOARD_TASK_CLIP),
    );
    DraftPrompt {
        system_prompt,
        user_prompt,
        max_tokens: 512,
        temperature: 0.4,
    }
}

// --------------------------------------------------------------------------
// Win32 clipboard + front-window helpers (local, unprivileged, text-only)
// --------------------------------------------------------------------------

/// CF_UNICODETEXT = 13 — the only format this lane reads or writes.
#[cfg(windows)]
const CF_UNICODETEXT: u32 = 13;

#[cfg(windows)]
pub(crate) fn read_clipboard_text() -> Result<String, String> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("The system clipboard is not reachable right now.".to_string());
        }
        let result = internal_read(CF_UNICODETEXT);
        let _ = CloseClipboard();
        return result;

        unsafe fn internal_read(format: u32) -> Result<String, String> {
            if IsClipboardFormatAvailable(format) == 0 {
                return Err(
                    "The clipboard has no text — copy the text you want a draft for first."
                        .to_string(),
                );
            }
            let handle = GetClipboardData(format);
            if handle.is_null() {
                return Err("The clipboard text could not be read.".to_string());
            }
            let chars = GlobalLock(handle) as *const u16;
            if chars.is_null() {
                return Err("The clipboard text could not be accessed.".to_string());
            }
            let mut len = 0usize;
            while *chars.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(chars, len));
            let _ = GlobalUnlock(handle);
            Ok(text)
        }
    }
}

#[cfg(windows)]
pub(crate) fn write_clipboard_text(text: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * 2;
    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err("The system clipboard is not reachable right now.".to_string());
        }
        let result = (|| -> Result<(), String> {
            EmptyClipboard();
            let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if handle.is_null() {
                return Err("The clipboard write could not allocate its buffer.".to_string());
            }
            let chars = GlobalLock(handle) as *mut u16;
            if chars.is_null() {
                let _ = GlobalFree(handle);
                return Err("The clipboard write could not lock its buffer.".to_string());
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), chars, utf16.len());
            let _ = GlobalUnlock(handle);
            if SetClipboardData(CF_UNICODETEXT, handle).is_null() {
                // Ownership never transferred — free our allocation.
                let _ = GlobalFree(handle);
                return Err("The clipboard write was refused.".to_string());
            }
            // After a successful SetClipboardData the SYSTEM owns the handle —
            // do not free it.
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

/// The foreground window's title — a bounded, title-class context fact. No
/// other app's window text is ever read here.
#[cfg(windows)]
pub(crate) fn front_window_title() -> Option<String> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut buf = [0u16; FRONT_TITLE_CLIP + 1];
        let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        let trimmed = title.trim().to_string();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

// --------------------------------------------------------------------------
// The one draft pipeline — shared by the hotkey thread and the command
// --------------------------------------------------------------------------
pub async fn run_draft(app: &tauri::AppHandle) -> DraftResult {
    use crate::llama::{Content, InferenceRequest, ModelManagerState};
    use tauri::Manager;

    let clipboard = draft_clipboard_read()?;
    if clipboard.trim().is_empty() {
        return Err(
            "The clipboard is empty — copy the text you want a draft for first.".to_string(),
        );
    }
    let front_title = draft_front_title();

    // Owner material from the vault (facts + style), read behind the shared
    // vault mutex on a blocking worker — never held across await points
    // (the UI-thread wedge doctrine).
    let vault_state = app.state::<crate::DesktopVaultState>();
    let vault_arc = vault_state.vault.clone();
    let vault_root = std::path::PathBuf::from(
        vault_state
            .vault_root
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?
            .clone(),
    );
    let material = tauri::async_runtime::spawn_blocking(move || {
        let vault_opt = vault_arc
            .lock()
            .map_err(|e| format!("State lock error: {}", e))?;
        let vault = vault_opt
            .as_ref()
            .ok_or("Unlock UnoOne first — the draft lane reads your profile facts and writing style from the vault.".to_string())?;
        let (_, facts_record) = crate::personalization::load_facts(&vault_root, vault)?;
        let facts = facts_record.facts.iter().filter(|f| !(f.text.starts_with("For ") && f.text.contains(" | "))).map(|f| f.text.clone()).collect::<Vec<_>>();
        let (_, style) = crate::personalization::load_style(&vault_root, vault)?;
        let style_samples = style
            .map(|s| s.samples.iter().map(|x| x.text.clone()).collect::<Vec<_>>())
            .unwrap_or_default();
        Ok::<DraftContext, String>(DraftContext {
            clipboard,
            front_title,
            style_samples,
            facts,
        })
    })
    .await
    .map_err(|e| format!("Draft worker failed: {}", e))??;

    // The ask, then the local model — the ONLY inference dependency.
    let prompt = build_draft_prompt(&material);
    let model_state = app.state::<ModelManagerState>();
    let manager = model_state
        .manager
        .lock()
        .await
        .clone()
        .ok_or("The local model is not started — start it in Models first.".to_string())?;
    let request = InferenceRequest {
        prompt: String::new(),
        system_prompt: Some(prompt.system_prompt),
        conversation_history: vec![crate::llama::ConversationTurn {
            role: "user".to_string(),
            content: Content::text(prompt.user_prompt),
            tool_calls: None,
            tool_call_id: None,
        }],
        max_tokens: Some(prompt.max_tokens),
        temperature: Some(prompt.temperature),
        stop_sequences: None,
        tools: None,
        // The draft is a one-shot reply — chain-of-thought only adds latency
        // (the same template decision the OCR / describe lanes measured: ~8x).
        disable_reasoning: Some(true),
        // Single-shot: nothing to trim.
        context_budget: None,
    };
    let response = manager
        .send_active_completion(&model_state, &request)
        .await
        .map_err(|e| format!("Draft inference failed: {}", e))?;
    let model_id = Some(response.model_id.clone()).filter(|id| !id.is_empty());

    // The draft lands in the clipboard. Unsent, always.
    let draft = clip_chars(response.text.trim(), DRAFT_ANSWER_CLIP);
    if draft.trim().is_empty() {
        return Err(
            "The model returned an empty draft — try again with the text still copied.".to_string(),
        );
    }
    draft_clipboard_write(&draft)?;

    let outcome = DraftOutcome {
        draft_chars: draft.chars().count(),
        model_id,
        front_title: material.front_title.clone(),
        context_note: response.context_note.clone(),
    };
    let _ = app.emit(
        "unoone-draft-ready",
        serde_json::json!({
            "chars": outcome.draft_chars,
            "model_id": outcome.model_id,
            "front_title": outcome.front_title,
            "context_note": outcome.context_note,
            "note": "Draft copied to your clipboard — review and paste it. Nothing was sent.",
        }),
    );
    Ok(outcome)
}

#[cfg(windows)]
fn draft_clipboard_read() -> Result<String, String> {
    read_clipboard_text()
}
#[cfg(not(windows))]
fn draft_clipboard_read() -> Result<String, String> {
    Err("The draft lane is a Windows lane in this build.".to_string())
}
#[cfg(windows)]
fn draft_clipboard_write(text: &str) -> Result<(), String> {
    write_clipboard_text(text)
}
#[cfg(not(windows))]
fn draft_clipboard_write(_text: &str) -> Result<(), String> {
    Err("The draft lane is a Windows lane in this build.".to_string())
}
#[cfg(windows)]
fn draft_front_title() -> Option<String> {
    front_window_title()
}
#[cfg(not(windows))]
fn draft_front_title() -> Option<String> {
    None
}

// --------------------------------------------------------------------------
// The global hotkey: Ctrl+Alt+D on a dedicated message-loop thread
// --------------------------------------------------------------------------
#[cfg(windows)]
const HOTKEY_ID: i32 = 0x44D0; // arbitrary per-process id

pub fn install(app: tauri::AppHandle) -> bool {
    #[cfg(windows)]
    {
        win_install(app)
    }
    #[cfg(not(windows))]
    {
        let _ = app;
        false
    }
}

use tauri::Emitter;

#[cfg(windows)]
fn win_install(app: tauri::AppHandle) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, MOD_ALT, MOD_CONTROL};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, TranslateMessage, MSG, WM_HOTKEY,
    };
    let app_for_loop = app;
    let spawned = std::thread::Builder::new()
        .name("draft-hotkey".into())
        .spawn(move || unsafe {
            // RegisterHotKey with a NULL window posts WM_HOTKEY to this thread's
            // own message queue — no hidden window needed for a hotkey-only loop.
            let registered = RegisterHotKey(
                std::ptr::null_mut(),
                HOTKEY_ID,
                MOD_CONTROL | MOD_ALT,
                0x44, // 'D'
            ) != 0;
            let _ = app_for_loop.emit(
                "unoone-draft-hotkey-status",
                serde_json::json!({
                    "registered": registered,
                    "hotkey": "Ctrl+Alt+D",
                }),
            );
            if !registered {
                return; // no chord, no loop — the chip never claims a dead hotkey
            }
            let mut msg: MSG = std::mem::zeroed();
            loop {
                let got = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
                if got <= 0 {
                    break; // WM_QUIT or error — the thread ends with the process
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if msg.message == WM_HOTKEY && msg.wParam as i32 == HOTKEY_ID {
                    let app = app_for_loop.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Err(err) = run_draft(&app).await {
                            // Every failure is surfaced honestly — never silent.
                            let _ = app.emit(
                                "unoone-draft-ready",
                                serde_json::json!({ "error": err, "hotkey": "Ctrl+Alt+D" }),
                            );
                        }
                    });
                }
            }
        });
    spawned.is_ok()
}

// --------------------------------------------------------------------------
// Tests: the prompt is the trust boundary — prove it stays in bounds.
// --------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    fn full_context() -> DraftContext {
        DraftContext {
            clipboard: "Can you send me the final design by tonight? — Maya".to_string(),
            front_title: Some("inbox — maya@design.example — Message (HTML)".to_string()),
            style_samples: vec!["Sure, sending by 6 pm 🙂".to_string()],
            facts: vec!["Works at the design studio".to_string()],
        }
    }

    #[test]
    fn the_prompt_carries_only_the_owner_material_and_the_draft_contract() {
        let prompt = build_draft_prompt(&full_context());
        assert!(prompt.system_prompt.contains("draft ONE reply"));
        assert!(prompt
            .system_prompt
            .contains("never invent facts about the owner"));
        assert!(prompt
            .system_prompt
            .contains("Output ONLY the draft reply text"));
        // The owner's clipboard text rides verbatim.
        assert!(prompt
            .user_prompt
            .contains("Can you send me the final design by tonight? — Maya"));
        // Front title is context-labelled; facts and style ride with their roles.
        assert!(prompt.user_prompt.contains("Front window title"));
        assert!(prompt.user_prompt.contains("Sure, sending by 6 pm"));
        assert!(prompt.user_prompt.contains("Works at the design studio"));
        // Parameters are the short-reply shape.
        assert_eq!(prompt.max_tokens, 512);
        assert!((prompt.temperature - 0.4).abs() < 1e-6);
    }

    #[test]
    fn a_long_paste_is_clipped_code_point_safely_not_by_bytes() {
        // Devanagari code points are 3 bytes each — byte truncation would
        // tear a character; the clip counts code points.
        let multi = "क".repeat(3_000);
        let context = DraftContext::bare(&multi);
        let prompt = build_draft_prompt(&context);
        let user_chars = prompt.user_prompt.chars().count();
        assert!(
            user_chars < 3_000 + 800,
            "the paste is clipped, not passed whole"
        );
        assert!(prompt.user_prompt.contains('…'), "the clip marker rides");
    }

    #[test]
    fn a_clipboard_only_context_is_honest_sans_style_and_facts() {
        let prompt = build_draft_prompt(&DraftContext::bare("meeting moved to 3 pm"));
        assert!(!prompt.user_prompt.contains("Facts you may rely on"));
        assert!(!prompt.user_prompt.contains("Write like the owner"));
        assert!(!prompt.user_prompt.contains("Front window title"));
        assert!(prompt.user_prompt.contains("meeting moved to 3 pm"));
    }
}
