//! Trusted main-window Sources/Prepared lane. Deliberately not registered as model tools.
use crate::DesktopVaultState;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};
use tauri::Manager;
use unoone_personal_provider_adapters::{
    self as p,
    google::Google,
    guardian,
    oauth::{self, OAuthConfig, PendingOAuth},
    store, Review,
};
use unoone_privacy_guardian as g;

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "SCREAMING_SNAKE_CASE",
    deny_unknown_fields
)]
pub enum NativeRequest {
    View,
    Configure {
        client_id: String,
        redirect_uri: String,
        #[serde(default)]
        client_secret: Option<String>,
    },
    Connect {
        write_scopes: bool,
    },
    Disconnect,
    Search {
        folder: String,
        query: String,
        page: Option<String>,
    },
    Message {
        folder: String,
        id: String,
    },
    Thread {
        folder: String,
        id: String,
    },
    Labels,
    Calendars {
        page: Option<String>,
    },
    Events {
        calendar: String,
        start: String,
        end: String,
        page: Option<String>,
    },
    FreeBusy {
        calendar: String,
        start: String,
        end: String,
    },
    Prepare {
        /// Review payloads are large; the IPC-bound enum is boxed so variant
        /// construction stays cheap and the enum size stays uniform.
        review: Box<Review>,
    },
    /// §3.6 guardian decision for a prepared operation, shown BEFORE Commit (no effect).
    GuardianPreview {
        operation_id: String,
    },
    /// Visible report/correct-warning control; records a correction note on the task.
    GuardianCorrection {
        task_id: String,
        fingerprint: String,
        kind: String,
        comment: String,
    },
    Commit {
        operation_id: String,
        exact_digest: String,
        /// Exact fingerprint of the WARN the person acknowledged in the UI; None = no acknowledgement.
        #[serde(default)]
        acknowledged_fingerprint: Option<String>,
    },
    Reconcile {
        operation_id: String,
        provider_id: String,
    },
}
fn open_system_browser(url: &str) -> Result<(), String> {
    if !url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?") {
        return Err("Invalid OAuth URL".into());
    }
    // §3.6 link-open hook: host-constructed destination still passes the guardian (no bypass path).
    let decision = g::check(
        &g::Intent::OpenLink {
            link: g::Link {
                display_text: "Google sign-in".into(),
                href: url.into(),
            },
            origin: g::ContentSource::UserTyped,
        },
        &g::Context {
            trusted_domains: vec!["google.com".into()],
            ..Default::default()
        },
    );
    g::enforce(&decision, None, p::now_ms()).map_err(|r| r.message)?;
    #[cfg(target_os = "windows")]
    let status = crate::console_child::hide_console(&mut std::process::Command::new("rundll32"))
        .arg("url.dll,FileProtocolHandler")
        .arg(url)
        .spawn();
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let status = std::process::Command::new("xdg-open").arg(url).spawn();
    status
        .map(|mut child| {
            let _reaper = std::thread::spawn(move || child.wait());
        })
        .map_err(|_| "Cannot open system browser".into())
}
fn callback(listener: std::net::TcpListener, redirect: &str) -> Result<String, String> {
    listener
        .set_nonblocking(true)
        .map_err(|_| "OAuth listener unavailable")?;
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((mut stream, peer)) => {
                if !peer.ip().is_loopback() {
                    continue;
                }
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .map_err(|_| "OAuth listener unavailable")?;
                let mut bytes = vec![0u8; 8192];
                let n = stream
                    .read(&mut bytes)
                    .map_err(|_| "OAuth callback interrupted")?;
                if n == 8192 {
                    return Err("OAuth callback oversized".into());
                }
                let request =
                    std::str::from_utf8(&bytes[..n]).map_err(|_| "Malformed OAuth callback")?;
                let line = request.lines().next().ok_or("Missing callback")?;
                let parts = line.split_whitespace().collect::<Vec<_>>();
                if parts.len() != 3
                    || parts[0] != "GET"
                    || !parts[1].starts_with("/oauth/callback?")
                {
                    continue;
                }
                let base = reqwest::Url::parse(redirect).map_err(|_| "Invalid redirect")?;
                let url = base
                    .join(parts[1])
                    .map_err(|_| "Invalid callback")?
                    .to_string();
                let _=stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nReturn to UnoOne. Authorization is being checked; this page is not proof of connection.");
                bytes.fill(0);
                return Ok(url);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100))
            }
            Err(_) => return Err("OAuth callback unavailable".into()),
        }
    }
    Err("OAuth cancelled or timed out; no account connected".into())
}
#[tauri::command]
pub async fn provider_request(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
    request: NativeRequest,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("Sources require native main-window user action".into());
    }
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    let vault = state.vault.clone();
    tauri::async_runtime::spawn_blocking(move|| {
        let mut guard=vault.lock().map_err(|_|"Vault unavailable")?;
        let check_session=||->Result<(),String>{ if app.state::<DesktopVaultState>().lock_epoch.load(Ordering::SeqCst)!=epoch {Err("Vault session changed; operation held for reconciliation".into())}else{Ok(())} };
        check_session()?;
        let vault=guard.as_mut().ok_or("Unlock local vault first")?;
        let mut local=store::load(vault)?;
        let rt=tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|_|"Provider worker unavailable")?;
        let result=rt.block_on(async {
            let mut data=Value::Null;
            match request {
                NativeRequest::View=>{
                    // §3.6 consent preview from the declared manifest, shown before Connect. No connector is enabled by viewing.
                    data=json!({"connector_consent_preview":{"read_only":guardian::google_manifest(None,false,p::now_ms()).consent_preview(),"reviewed_actions":guardian::google_manifest(None,true,p::now_ms()).consent_preview()},"egress_policy":"default offline; only the declared endpoints above are reachable, no reputation lookup, no cloud fallback"});
                },
                NativeRequest::Configure{client_id,redirect_uri,client_secret}=> {
                    if local.tokens.is_some(){return Err("Disconnect before changing account configuration".into());}
                    let config=OAuthConfig{client_id,redirect_uri,client_secret}; config.validate_desktop()?; local.config=Some(config);
                }
                NativeRequest::Connect{write_scopes}=> {
                    let config=local.config.clone().ok_or("UNCONFIGURED: configure your native Desktop OAuth client")?;
                    let uri=config.validate_desktop()?;
                    let listener=std::net::TcpListener::bind(("127.0.0.1",uri.port().ok_or("Redirect port missing")?)).map_err(|_|"Cannot bind registered loopback redirect; choose another configured port")?;
                    let pending=PendingOAuth::begin(config.clone(),write_scopes,p::now_ms())?;
                    open_system_browser(&pending.authorization_url)?;
                    let response=callback(listener,&config.redirect_uri)?;
                    let tokens=pending.finish(&response,p::now_ms()).await?;
                    if local.tokens.as_ref().is_some_and(|old|old.account()!=tokens.account()){return Err("Account changed; disconnect old account before connecting another".into());}
                    local.tokens=Some(tokens);
                }
                NativeRequest::Disconnect=> {
                    // Revoke locally even when offline. Provider revocation is best effort,
                    // surfaced explicitly; no old local grant/token remains usable.
                    let remote=if let Some(tokens)=&local.tokens {oauth::revoke(tokens).await.err()}else{None};
                    local.tokens=None;
                    for entry in &mut local.entries {if entry.status==p::CommitStatus::Prepared {entry.status=p::CommitStatus::Rejected;}}
                    data=json!({"revocation_warning":remote});
                }
                NativeRequest::Prepare{review}=> {
                    let review=*review;
                    local.prepare(review.clone(),p::now_ms())?;
                    store::task_note(vault,&review,"PREPARED locally, no external effect; exact local review required")?;
                }
                NativeRequest::GuardianPreview{operation_id}=> {
                    let entry=local.entries.iter().find(|e|e.review.operation_id==operation_id).ok_or("Unknown operation")?;
                    data=json!({"decision":guardian::decision(&entry.review,&guardian::context(&local)),"manifest_preview":guardian::google_manifest(local.tokens.as_ref().map(|t|t.account()),local.tokens.as_ref().is_some_and(|t|t.scopes().len()>2),p::now_ms()).consent_preview()});
                }
                NativeRequest::GuardianCorrection{task_id,fingerprint,kind,comment}=> {
                    let kind=match kind.as_str(){"FALSE_ALARM"=>g::CorrectionKind::FalseAlarm,"CONFIRMED_HARMFUL"=>g::CorrectionKind::ConfirmedHarmful,"MISSED_WARNING"=>g::CorrectionKind::MissedWarning,_=>return Err("Unknown correction kind".into())};
                    if fingerprint.len()>2048||comment.len()>2048 {return Err("Correction text bound".into());}
                    guardian::task_note(vault,&task_id,&g::Correction::new(kind,&fingerprint,&comment,p::now_ms()).ledger_note(),p::now_ms())?;
                }
                NativeRequest::Commit{operation_id,exact_digest,acknowledged_fingerprint}=> {
                    check_session()?;
                    let config=local.config.as_ref().ok_or("UNCONFIGURED")?;
                    oauth::refresh_guarded(config,local.tokens.as_mut().ok_or("Connect account first")?,p::now_ms(),&check_session).await?;
                    let (review,grant)=local.begin_commit(&operation_id,&exact_digest,p::now_ms())?;
                    // §3.6 host-owned guardian BEFORE reserving the attempt: BLOCK/unacknowledged WARN never dispatches.
                    let ctx=guardian::context(&local);
                    let guardian_receipt=match guardian::enforce(&review,&ctx,acknowledged_fingerprint.as_deref(),p::now_ms()) {
                        Ok(receipt)=>receipt,
                        Err(message)=> {
                            if let Some(decision)=guardian::decision(&review,&ctx) {
                                if let Err(refusal)=g::enforce(&decision,None,p::now_ms()) { let _=guardian::task_note(vault,&review.task_id,&refusal.receipt.ledger_note(),p::now_ms()); }
                            }
                            return Err(message);
                        }
                    };
                    store::save(vault,&local)?; // durable uncertainty BEFORE any side effect
                    store::task_note(vault,&review,"NEEDS_RECONCILIATION: attempt reserved; no automatic retry")?;
                    if let Some(receipt)=&guardian_receipt { guardian::task_note(vault,&review.task_id,&receipt.ledger_note(),p::now_ms())?; }
                    check_session()?;
                    let receipt=Google::new(local.tokens.as_ref().ok_or("Account disconnected")?)?.with_session_guard(&check_session).with_guardian(ctx,acknowledged_fingerprint).commit(&review,&grant,p::now_ms()).await?;
                    check_session()?; local.finish(receipt.clone())?; store::save(vault,&local)?;
                    store::task_note(vault,&review,&format!("Provider readback VERIFIED: {} · {}. Task itself remains review-only.",receipt.provider_id,receipt.detail))?;
                    data=json!(receipt);
                }
                NativeRequest::Reconcile{operation_id,provider_id}=> {
                    let entry=local.entries.iter().find(|e|e.review.operation_id==operation_id).ok_or("Unknown operation")?.clone();
                    if entry.status!=p::CommitStatus::NeedsReconciliation {return Err("Only uncertain operations reconcile; no replay".into());}
                    oauth::refresh_guarded(local.config.as_ref().ok_or("UNCONFIGURED")?,local.tokens.as_mut().ok_or("Connect account first")?,p::now_ms(),&check_session).await?;
                    let receipt=Google::new(local.tokens.as_ref().ok_or("Account disconnected")?)?.with_session_guard(&check_session).verify(&entry.review,&provider_id).await?;
                    check_session()?;local.finish(receipt.clone())?;store::save(vault,&local)?;
                    store::task_note(vault,&entry.review,&format!("Provider reconciliation readback VERIFIED: {}. Not an imported execution grant.",receipt.provider_id))?;
                    data=json!(receipt);
                }
                read=> {
                    oauth::refresh_guarded(local.config.as_ref().ok_or("UNCONFIGURED")?,local.tokens.as_mut().ok_or("Connect account first")?,p::now_ms(),&check_session).await?;
                    let google=Google::new(local.tokens.as_ref().ok_or("Account disconnected")?)?.with_session_guard(&check_session);
                    data=match read {
                        NativeRequest::Search{folder,query,page}=>google.search(&folder,&query,page.as_deref()).await?,
                        NativeRequest::Message{folder,id}=>google.message(&folder,&id).await?,
                        NativeRequest::Thread{folder,id}=>google.thread(&folder,&id).await?,
                        NativeRequest::Labels=>google.labels().await?,
                        NativeRequest::Calendars{page}=>google.calendars(page.as_deref()).await?,
                        NativeRequest::Events{calendar,start,end,page}=>google.events(&calendar,&start,&end,page.as_deref()).await?,
                        NativeRequest::FreeBusy{calendar,start,end}=>google.free_busy(&calendar,&start,&end).await?,
                        _=>return Err("Unsupported provider action".into())
                    };
                }
            }
            check_session()?; store::save(vault,&local)?;
            Ok::<Value,String>(json!({"sources":local.view(),"data":data}))
        });
        result
    }).await.map_err(|_|"Provider worker interrupted; reload and reconcile, never repeat send".to_string())?
}

// Stable surface: no caller-controlled folder, query, identifier, interval,
// credential, network destination, write verb or approval bit.
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SafeAccountAction {
    Inspect {},
    Inbox { binding: String },
    Agenda { binding: String },
    Revoke { binding: String },
}

fn account_view(local: &store::LocalState, epoch: u64) -> Value {
    use sha2::{Digest, Sha256};
    let account = local.tokens.as_ref().map(|t| t.account());
    let scopes = local
        .tokens
        .as_ref()
        .map(|t| t.scopes())
        .unwrap_or_default();
    let configured = local.config.is_some();
    let pending = local
        .entries
        .iter()
        .filter(|e| e.status == p::CommitStatus::Prepared)
        .count();
    // Bind to the exact persisted grant/config and operation ledger, not just
    // labels or counts. Stream into a process-salted digest; no credentials or
    // operation payloads are included in the webview projection.
    static GENERATION: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    let mut revision = Sha256::new();
    revision.update(GENERATION.get_or_init(rand::random));
    revision.update(epoch.to_le_bytes());
    serde_json::to_writer(&mut revision, local).expect("serializable provider record");
    let binding = hex::encode(revision.finalize());
    json!({"binding":binding,"account":account,"configured":configured,"pending":pending,
        "scopes":scopes,"required":p::SCOPES_READ})
}

fn preview_text(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(180)
        .collect()
}

fn agenda_rows(value: &Value) -> Vec<String> {
    value["items"]
        .as_array()
        .into_iter()
        .flatten()
        .take(50)
        .map(|event| {
            let start = &event["start"];
            let time = start["dateTime"]
                .as_str()
                .or_else(|| start["date"].as_str())
                .unwrap_or("Time unavailable");
            format!(
                "{} · {}",
                preview_text(time),
                preview_text(event["summary"].as_str().unwrap_or("Untitled"))
            )
        })
        .collect()
}

static READING: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[tauri::command]
pub async fn safe_account(
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
    state: tauri::State<'_, DesktopVaultState>,
    request: SafeAccountAction,
) -> Result<Value, String> {
    if window.label() != "main" {
        return Err("Main window required".into());
    }
    let epoch = state.lock_epoch.load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || account_worker(app, epoch, request))
        .await
        .map_err(|_| "Account worker interrupted".to_owned())?
}

fn account_worker(
    app: tauri::AppHandle,
    epoch: u64,
    request: SafeAccountAction,
) -> Result<Value, String> {
    let state = app.state::<DesktopVaultState>();
    let check = || -> Result<(), String> {
        if state.lock_epoch.load(Ordering::SeqCst) != epoch || !state.is_unlocked_mirror() {
            return Err("Unlock and inspect again".into());
        }
        Ok(())
    };
    let load = || -> Result<store::LocalState, String> {
        let mut guard = state.vault.lock().map_err(|_| "Vault unavailable")?;
        check()?;
        let local = store::load(guard.as_mut().ok_or("Locked")?)?;
        check()?;
        Ok(local)
    };
    let mut local = load()?;
    let view = account_view(&local, epoch);
    let (binding, kind) = match request {
        SafeAccountAction::Inspect {} => {
            check()?;
            return Ok(json!({"view":view}));
        }
        SafeAccountAction::Inbox { binding } => (binding, Some(0)),
        SafeAccountAction::Agenda { binding } => (binding, Some(1)),
        SafeAccountAction::Revoke { binding } => (binding, None),
    };
    if view["binding"].as_str() != Some(binding.as_str()) {
        return Err("Inspect account again".into());
    }
    let Some(kind) = kind else {
        // Local-only disconnect works without networking, config or tokens.
        let mut guard = state.vault.lock().map_err(|_| "Vault unavailable")?;
        check()?;
        let vault = guard.as_mut().ok_or("Locked")?;
        let mut current = store::load(vault)?;
        if account_view(&current, epoch) != view {
            return Err("Account changed".into());
        }
        current.tokens = None;
        for e in &mut current.entries {
            if e.status == p::CommitStatus::Prepared {
                e.status = p::CommitStatus::Rejected;
            }
        }
        check()?;
        store::save(vault, &current)?;
        check()?;
        return Ok(json!({"view":account_view(&current,epoch)}));
    };
    let _single = READING.try_lock().map_err(|_| "Read already pending")?;
    let token = local.tokens.as_ref().ok_or("Disconnected")?;
    let required = p::SCOPES_READ[kind];
    if local.config.is_none() || !token.scopes().iter().any(|s| s == required) {
        return Err("Missing grant".into());
    }
    let account = token.account();
    if !account.contains('@')
        || !account.bytes().all(|b| b.is_ascii_graphic())
        || token
            .scopes()
            .iter()
            .any(|s| !s.bytes().all(|b| b.is_ascii_graphic()))
    {
        return Err("Invalid grant metadata".into());
    }
    let start = chrono::Utc::now();
    let end = (start + chrono::Duration::days(7)).to_rfc3339();
    let start = start.to_rfc3339();
    let description = if kind == 0 {
        "Gmail Inbox: list up to 50 IDs, fetch up to 3 full messages and display subjects only"
            .to_owned()
    } else {
        format!("Primary Calendar: up to 50 events overlapping {start} to {end}; display starts and titles only")
    };
    let guard = || -> Result<(), String> {
        if account_view(&load()?, epoch) != view {
            return Err("Account changed".into());
        }
        check()
    };
    guard()?;
    if !crate::deploy::confirm(format!("Allow ONE online Google read for {account}?\n{description}\nRequired: {required}\nAll saved scopes: {}\nMay refresh access and verify Gmail profile. No message/calendar changes or model history.",token.scopes().join(", "))) {return Err("Read declined".into());}
    guard()?;
    // Never hold vault authority across a modal prompt or provider I/O.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Worker unavailable")?;
    let read = async {
        guard()?;
        oauth::refresh_guarded(
            local.config.as_ref().ok_or("Missing configuration")?,
            local.tokens.as_mut().ok_or("Disconnected")?,
            p::now_ms(),
            &guard,
        )
        .await?;
        // Refresh may legitimately rotate credentials. Keep them ephemeral;
        // the guard still compares the *stored* record to the original binding.
        guard()?;
        let refreshed = local.tokens.as_ref().ok_or("Disconnected")?;
        if view["account"].as_str() != Some(refreshed.account())
            || view["scopes"] != json!(refreshed.scopes())
        {
            return Err("Grant changed".to_owned());
        }
        let google = Google::new(refreshed)?.with_session_guard(&guard);
        if kind == 1 {
            return Ok(agenda_rows(
                &google.events("primary", &start, &end, None).await?,
            ));
        }
        let page = google.search("INBOX", "", None).await?;
        let mut rows = Vec::new();
        for item in page["messages"].as_array().into_iter().flatten().take(3) {
            let message = google
                .message("INBOX", item["id"].as_str().ok_or("Invalid message")?)
                .await?;
            let subject = message["payload"]["headers"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|h| {
                    h["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("subject"))
                })
                .and_then(|h| h["value"].as_str())
                .unwrap_or("No subject");
            rows.push(preview_text(subject));
        }
        Ok(rows)
    };
    let rows = rt
        .block_on(read)
        .map_err(|_| "Read unavailable; inspect permissions again")?;
    guard()?;
    Ok(json!({"view":view,"rows":rows,"description":description,"used":required}))
}

#[cfg(test)]
mod safe_account_tests {
    use super::*;
    #[test]
    fn fixed_reads_only() {
        for invalid in [
            json!({"action":"commit","binding":"test"}),
            json!({"action":"inbox","binding":"test","approved":true}),
            json!({"action":"agenda","binding":"test","calendar":"other"}),
            json!({"action":"revoke"}),
            json!({"action":"inspect","url":"other"}),
        ] {
            assert!(serde_json::from_value::<SafeAccountAction>(invalid).is_err());
        }
    }
    #[test]
    fn offline_inspection_bound_to_epoch_and_vault() {
        let mut local = store::LocalState {
            version: 1,
            vault_id: "one".into(),
            config: None,
            tokens: None,
            entries: vec![],
        };
        let view = account_view(&local, 0);
        assert_eq!(view["scopes"], json!([]));
        assert_ne!(view["binding"], account_view(&local, 1)["binding"]);
        local.vault_id = "two".into();
        assert_ne!(view["binding"], account_view(&local, 0)["binding"]);
    }
    #[test]
    fn binding_rejects_same_label_grant_and_same_count_operation_swaps() {
        let mut local: store::LocalState = serde_json::from_value(json!({
            "version":1,"vault_id":"fixture","config":null,
            "tokens":{"access_token":"fixture-access","refresh_token":"fixture-refresh",
                "expires_ms":0,"account":"user@example.invalid","scopes":[]},
            "entries":[{"status":"PREPARED","digest":"fixture","receipt":null,
                "review":{"operation_id":"one","task_id":"task","account":"user@example.invalid",
                "container":"INBOX","owner_replica":"local","prepared_ms":1,
                "mutation":{"operation":"LABEL","message_id":"message","add":[],"remove":[]}}}]
        }))
        .unwrap();
        let first = account_view(&local, 1);
        assert!(!first.to_string().contains("fixture-refresh"));
        local.entries[0].review.operation_id = "two".into();
        let second = account_view(&local, 1);
        assert_eq!(first["pending"], second["pending"]);
        assert_ne!(first["binding"], second["binding"]);
        let mut replacement = serde_json::to_value(&local.tokens).unwrap();
        replacement["refresh_token"] = json!("replacement");
        local.tokens = serde_json::from_value(replacement).unwrap();
        assert_ne!(second["binding"], account_view(&local, 1)["binding"]);
    }
    #[test]
    fn calendar_projection_omits_private_fields() {
        let event = json!({"start":{"date":"2026-01-01"},"summary":"Demo\n","description":"not for UI","attendees":["other"]});
        let rows = agenda_rows(&json!({"items":vec![event;51]}));
        assert_eq!(rows.len(), 50);
        assert_eq!(rows[0], "2026-01-01 · Demo");
    }
}
