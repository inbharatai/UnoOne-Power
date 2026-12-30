//! Handle a single on-device inventory before any provider is constructed.
use super::folder_query::Inventory;
use super::*;
use crate::granted_fs::EntryKind;

fn checked_listing(
    request: Inventory,
    raw: &str,
    target: &Path,
    folders: GrantedFolders,
    lease: crate::desktop_process::ProcessLease,
    cancel: &CancellationToken,
) -> Result<inbharat_harness_core::RunOutcome, String> {
    use inbharat_harness_core::EventData;
    const FAILED: &str = "I couldn't verify the folder listing. Check the folder and its permission. Nothing sent to a provider.";
    if folder_query::parse(raw) != Some(request) || cancel.is_cancelled() {
        return Err(FAILED.into());
    }
    let action = desktop_inventory_action(target)?;
    let broker = GrantedFolderBroker::with_process_lease(folders, std::iter::empty(), lease)
        .with_inventory(target.to_owned(), request.entries);
    let allowed = CapabilitySet::from_slice(&[Capability::FileRead]);
    let harness = HarnessBuilder::embedded(Arc::new(broker))
        .map_err(|_| FAILED)?
        .sandbox_provider(Arc::new(DesktopSandbox {
            granted: allowed.clone(),
            trusted_process: false,
            public_search: false,
        }))
        .register_tool(Arc::new(ListFilesTool::default()))
        .map_err(|_| FAILED)?
        .build();
    let options = RunOptions {
        explicit_level: Some(ExecutionLevel::L1),
        capabilities: allowed,
        pre_resolved_action: Some(action),
        require_initial_tool: true,
        deterministic_consult: false,
        web_lane_veto: true,
        corrective_retries: 0,
        recovery_attempts: 0,
        memory: MemoryOptions {
            max_context_bytes: 0,
            ..MemoryOptions::default()
        },
        ..RunOptions::default()
    };
    let (mut out, session) = harness.run(raw, &options, cancel).map_err(|_| FAILED)?;
    if cancel.is_cancelled() || out.tool_calls != 1 || out.decision.level != ExecutionLevel::L1 {
        return Err(FAILED.into());
    }
    // Only a single verified fs.list event for the resolved path can be rendered.
    let (mut call, mut entries, mut verified) = (None, None, false);
    for event in session.events() {
        match &event.data {
            EventData::ToolCall {
                call_id,
                tool_id,
                arguments,
            } => {
                let args = arguments.as_object().ok_or(FAILED)?;
                if call.is_some()
                    || tool_id != "fs.list"
                    || args.len() != 1
                    || args.get("path").and_then(Value::as_str) != target.to_str()
                {
                    return Err(FAILED.into());
                }
                call = Some(call_id);
            }
            EventData::ToolResult {
                call_id,
                tool_id,
                output,
                synthesized,
            } => {
                if call != Some(call_id)
                    || tool_id != "fs.list"
                    || *synthesized
                    || entries.is_some()
                {
                    return Err(FAILED.into());
                }
                entries = Some(output.as_array().ok_or(FAILED)?);
            }
            EventData::Verification {
                call_id, passed, ..
            } => {
                if verified || call != Some(call_id) || entries.is_none() || !*passed {
                    return Err(FAILED.into());
                }
                verified = true;
            }
            _ => {}
        }
    }
    let names = entries.filter(|_| verified).ok_or(FAILED)?;
    let kind = match request.entries {
        EntryKind::Folders => "Folders",
        EntryKind::Files => "Files",
        EntryKind::All => "Entries",
    };
    // Present names as inert text. Do not interpret a file name as a link or instruction.
    let mut text = format!("{kind} in {} ({})\n", request.folder.label(), names.len());
    for (index, name) in names.iter().enumerate() {
        let name = name.as_str().ok_or(FAILED)?;
        if index >= 500 || text.len() + name.len() > 32 * 1024 {
            text.push_str(&format!("\nShowing {index} of {} entries.", names.len()));
            break;
        }
        if !name.is_empty() {
            let clean = name.replace(char::is_control, " ").replace('`', "ˋ");
            text.push_str(&format!("\n- `{clean}`"));
        }
    }
    text.push_str(&format!(
        "\n\nChecked on this device with fs.list in `{}`.",
        target.display().to_string().replace('`', "ˋ")
    ));
    out.output = text;
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute(
    app: tauri::AppHandle,
    request: Inventory,
    raw: String,
    owner: String,
    root: PathBuf,
    epoch: u64,
    revision: u64,
    thread: String,
    run: u64,
    cancel: CancellationToken,
) -> Result<inbharat_harness_core::RunOutcome, String> {
    const CHANGED: &str = "The session or folder changed. No listing was returned.";
    let state = app.state::<DesktopVaultState>();
    let live = || {
        !cancel.is_cancelled()
            && state.is_unlocked_mirror()
            && state.lock_epoch.load(std::sync::atomic::Ordering::SeqCst) == epoch
    };
    let current = || {
        live()
            && crate::smartbridge_store::settings(
                &state.vault,
                crate::smartbridge_store::Request::View,
            )
            .is_ok_and(|v| v.vault_id == owner && v.revision == revision)
            && state.vault.lock().is_ok_and(|slot| {
                slot.as_ref().is_some_and(|v| {
                    v.is_unlocked()
                        && v.vault_id() == Some(owner.as_str())
                        && v.vault_root() == root.as_path()
                })
            })
            && live()
    };
    if !current() || !root.is_absolute() {
        return Err(CHANGED.into());
    }
    let path = known_folder_for_app(&app, request.folder).ok_or_else(|| {
        format!(
            "Windows couldn't locate {}. No folders were read.",
            request.folder.label()
        )
    })?;
    let stable = || {
        known_folder_for_app(&app, request.folder).as_deref() == Some(path.as_path())
            && checked_root(&path, &root.to_string_lossy()).is_some()
    };
    if !stable() {
        return Err("That folder could not be verified safely. No listing was made.".into());
    }
    let verdict = app
        .state::<SafetyGuardState>()
        .guard
        .lock()
        .map_err(|_| CHANGED)?
        .review_action(&ToolAction {
            action_id: format!("inventory-{run}"),
            tool_name: "fs.list".into(),
            parameters: serde_json::json!({"path":path}),
            confidence: None,
            raw_output: "{}".into(),
        });
    if !verdict.approved || verdict.modified_parameters.is_some() || !current() {
        return Err("The local read was blocked by the device policy.".into());
    }
    let denied = || {
        format!("I need access to {} to list it. Check folder access in Settings. Nothing was sent to a provider.",request.folder.label())
    };
    file_handoff::request_desktop_grant(&app, &path, live).map_err(|_| denied())?;
    if !current() || !stable() || file_handoff::desktop_grant(&path).is_err() {
        return Err(CHANGED.into());
    }
    let fenced = file_handoff::bound_folder(&path, &root.to_string_lossy())
        .ok_or("The folder path no longer matches its verified location. No listing was returned.")?;
    let folders = GrantedFolders::new(vec![fenced]).map_err(|_| denied())?;
    let lease = app
        .state::<crate::desktop_process::DesktopProcessState>()
        .lease();
    let emit = |phase, detail: String| {
        let _ = app.emit_to(
            "main",
            "agent-progress",
            AgentProgressEvent {
                phase,
                tool: "fs.list".into(),
                detail,
                code_preview: None,
                at: progress_timestamp(),
                kind: None,
                run_id: thread.clone(),
                meta: None,
            },
        );
    };
    emit(
        "call",
        format!("Listing {} on this device", request.folder.label()),
    );
    let result = checked_listing(request, &raw, &path, folders, lease, &cancel);
    if !current() || !stable() || file_handoff::desktop_grant(&path).is_err() {
        return Err(CHANGED.into());
    }
    emit(
        "result",
        if result.is_ok() {
            "Verified local listing".into()
        } else {
            "Listing unavailable".into()
        },
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_process::DesktopProcessState;
    #[test]
    fn one_local_listing_needs_no_model_and_preserves_scope() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("Redirected OneDrive").join("Bureau");
        std::fs::create_dir_all(dir.join("folder_one")).unwrap();
        std::fs::write(dir.join("test.txt"), "never read the content").unwrap();
        let outside = tempfile::tempdir().unwrap();
        let vault = tempfile::tempdir().unwrap();
        let vault = vault.path().to_str().unwrap();
        let dir = validate_grant_path(&dir, vault).unwrap();
        let check = |query: &str, root: &Path, token: &CancellationToken| {
            let request = folder_query::parse(query).unwrap();
            let normal = validate_grant_path(root, vault).unwrap();
            let fence = file_handoff::bound_folder(&normal, vault).unwrap();
            let folders = GrantedFolders::new(vec![fence]).unwrap();
            checked_listing(
                request,
                query,
                &dir,
                folders,
                DesktopProcessState::default().lease(),
                token,
            )
        };
        let token = CancellationToken::new();
        let q = "whyat all folders are in myd ekstop";
        assert!(check(q, outside.path(), &token).is_err());
        for (raw, folder, file) in [
            (q, true, false),
            ("list folders in my Documents", true, false),
            ("list files in Downloads", false, true),
            ("what is on my desktop?", true, true),
        ] {
            let out = check(raw, &dir, &token).unwrap();
            assert_eq!(out.tool_calls, 1);
            assert_eq!(out.output.contains("folder_one"), folder);
            assert_eq!(out.output.contains("test.txt"), file);
            assert!(!out.output.contains("never read the content"));
        }
        token.cancel(CancelCause::User);
        assert!(check(q, &dir, &token).is_err());
    }
}
