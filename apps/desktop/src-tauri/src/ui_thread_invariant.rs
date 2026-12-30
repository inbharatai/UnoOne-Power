//! Static UI-thread invariant (wedge cure 2026-11-13).
//!
//! Tauri v2 runs every synchronous `#[tauri::command]` on the UI/event-loop
//! thread. Any such command that can block on the shared vault mutex
//! (`Arc<Mutex<Option<Vault>>>`) wedges the whole pump for the full worker
//! hold time — this is exactly the wedge class root-caused from four live
//! on-onset stack snapshots in November 2026 (recall_chat_memory,
//! assistant_list_items, chat_list_threads, and the boot-8 scan path) and
//! cured by converting every vault-touching command to
//! `async fn` + `tauri::async_runtime::spawn_blocking`.
//!
//! This battery test parses the crate's own sources and FAILS if any
//! non-allowlisted sync command body can block on the vault mutex, so the
//! regression can never ship again. New sync commands are free — just keep
//! their vault work inside `spawn_blocking` (or make them async).
//!
//! Remaining historical exceptions; release credential operations must use workers.
//!   - dev_bypass_unlock: prototype-only developer feature.
//!
//! Patterns flagged (whitespace-stripped body match):
//!   - `.vault.lock(`  — acquiring the shared vault mutex
//!   - `with_task_vault(` — assistant.rs helper that acquires it
//!   - `status_now(` — assistant.rs status helper that acquires it
//!
//! A sync command flagged by any of these must either allowlist itself above
//! with a WHY comment, or move its vault work into a blocking worker.

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    const ALLOWLIST: &[&str] = &["dev_bypass_unlock"];

    fn flag(body_ws_stripped: &str) -> Option<&'static str> {
        if body_ws_stripped.contains(".vault.lock(") {
            return Some(".vault.lock(");
        }
        if body_ws_stripped.contains("with_task_vault(") {
            return Some("with_task_vault(");
        }
        if body_ws_stripped.contains("status_now(") {
            return Some("status_now(");
        }
        None
    }

    fn brace_body(src: &str, open: usize) -> &str {
        let bytes = src.as_bytes();
        let mut depth = 0usize;
        for i in open..bytes.len() {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &src[open + 1..i];
                    }
                }
                _ => {}
            }
        }
        &src[open + 1..]
    }

    #[test]
    fn no_sync_tauri_command_blocks_on_the_vault_mutex_on_the_ui_thread() {
        let src_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut checked = 0usize;
        let mut violations: Vec<String> = Vec::new();

        let mut files: Vec<PathBuf> = std::fs::read_dir(&src_dir)
            .expect("src directory readable")
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().map(|e| e == "rs").unwrap_or(false))
            .collect();
        files.sort();

        for path in files {
            let fname = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("<unknown>");
            let src = std::fs::read_to_string(&path).expect("source readable");
            let mut cursor = 0usize;
            while let Some(rel) = src[cursor..].find(TAURI_COMMAND_ATTR) {
                let at = cursor + rel;
                let after = &src[at + TAURI_COMMAND_ATTR.len()..];
                // The declaration may be pub or pub(crate); find the fn name.
                let fn_rel = match after.find("fn ") {
                    Some(i) => i,
                    None => break,
                };
                let decl = &after[fn_rel..];
                let name_start = 3; // past "fn "
                let decl_rest = &decl[name_start..];
                let name_end = decl_rest
                    .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .unwrap_or(decl_rest.len());
                let name = &decl_rest[..name_end];
                // `async` (if present) sits between the attribute and `fn`:
                // sync declarations only ever carry pub/pub(crate) there.
                let is_async = after[..fn_rel].contains("async");
                cursor = at + TAURI_COMMAND_ATTR.len() + fn_rel;

                // Body starts at the first '{' after the signature opener '('.
                let open = match after
                    .find('(')
                    .map(|p| at + TAURI_COMMAND_ATTR.len() + p + after[p..].find('{').unwrap_or(0))
                {
                    Some(o) => o,
                    None => break,
                };
                let body_ws = brace_body(&src, open)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>();
                checked += 1;

                if is_async {
                    continue; // async commands run off the UI thread
                }
                if ALLOWLIST.contains(&name) {
                    continue; // documented allowlist above
                }
                if let Some(hit) = flag(&body_ws) {
                    violations.push(format!(
                        "sync #[tauri::command] `{name}` in {fname} can block on the vault mutex via `{hit}` — move the vault work into tauri::async_runtime::spawn_blocking (wedge invariant)"
                    ));
                }
            }
        }

        assert!(
            checked > 100,
            "command scan unexpectedly small ({checked}) — parse drift, fix the parser"
        );
        assert!(
            violations.is_empty(),
            "wedge invariant violated:\n{}",
            violations.join("\n")
        );
    }

    const TAURI_COMMAND_ATTR: &str = "#[tauri::command]";
}
