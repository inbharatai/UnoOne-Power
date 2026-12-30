//! Knowledge's dedicated no-model, no-history reader. Explicit local requests
//! return either one checked source, one reviewed default, or a hold.
use crate::{
    knowledge_commands::{chat, KnowledgeState},
    learning_preferences::resolve,
    DesktopVaultState,
};
use tauri::Manager;
#[tauri::command]
pub async fn local_reference(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    query: String,
) -> Result<String, String> {
    crate::require_main(&window)?;
    if query.trim().is_empty() || query.len() > 2048 || query.chars().any(char::is_control) {
        return Err("Enter one short question".into());
    }
    let pass = crate::semantic_memory::active_pass().ok_or("Unlock the Vault first")?;
    tauri::async_runtime::spawn_blocking(move || {
        let _lease = crate::session_commit::post_run(|| pass.current()).ok_or("Changed session")?;
        let state = app.state::<DesktopVaultState>();
        let shared = state.vault.clone();
        let owner = {
            let lock = shared.lock().map_err(|_| "Vault busy")?;
            lock.as_ref()
                .filter(|v| pass.valid(v))
                .and_then(|v| v.vault_id())
                .ok_or("Unlock the original Vault")?
                .to_owned()
        };
        let text = if let Some(q) = resolve::parse(&query) {
            let answer = resolve::lookup(shared.clone(), &owner, &q)?;
            if answer != resolve::lookup(shared, &owner, &q)? {
                return Err("Default changed. Try again.".to_owned());
            }
            answer
        } else {
            let service = app.state::<KnowledgeState>().service();
            chat::answer(&service, &query, true).unwrap_or_else(|| chat::HOLD.into())
        };
        if !pass.current() {
            return Err("Vault changed; lookup discarded".to_owned());
        }
        Ok(text)
    })
    .await
    .map_err(|_| "Knowledge check interrupted".to_owned())?
}
