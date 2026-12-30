#![allow(dead_code)]
//! Website connections — browser-login connections registered automatically
//! (2026-10-19 brief). A user opens/asks UnoOne to open a website in its own
//! browser lane, signs in THEMSELVES, and UnoOne detects the login with
//! site-specific evidence and registers the connection under "Connected
//! accounts". Later authorized tasks reach the site through the SAME browser
//! session (browser.act) — the connection is a pointer to a persistent
//! WebView2-profile session, never a credential store.
//!
//! HONESTY CONTRACT
//! ----------------
//! - "Website opened", "login detected" and "user-confirmed sign-in" are
//!   different results recorded as different statuses/evidence levels.
//!   A loaded page is NEVER treated as proof of authentication.
//! - Evidence is site-specific (a small conservative marker table). Sites
//!   whose logged-in host differs from the login host (mail.google.com) get
//!   host-is-strong evidence; QR-screened sites (WhatsApp Web) degrade to
//!   `needs_verification` where the USER confirms — never guessed.
//! - During federated login (Notion via Google) the connection always
//!   belongs to the TARGET service the user asked to open — evidence is only
//!   evaluated against that target's hosts, so a Google sign-in can never
//!   create or mark a Gmail connection.
//! - Disconnect removes UnoOne's registry entry ONLY. It does NOT sign the
//!   site out and does NOT revoke anything: the method is a browser session
//!   the user made. UI copy says so.
//! - No cookie/credential bytes are ever read, stored, or exposed here. The
//!   registry record stores status metadata only. Session material lives in
//!   the shared WebView2 profile (browser.rs documents its honest status).
//! - Background checking is NOT enabled automatically. The registry carries
//!   a `monitoring_enabled` flag (default false). When enabled, the
//!   assistant's sweep-side passive watch ([`webconn_watch`]) observes what
//!   the shared browser already shows for that connection — reading only
//!   what is on screen, never opening windows or navigating — and a
//!   signed-out flip raises an assistant reconnect item + alert. Status
//!   chips update from the watch for ALL connections either way.
//!
//! STORAGE: one fixed-record-id `CONTEXT_SNAPSHOT` vault record
//! (`web_connection_registry`), the provider-store pattern: the registry can
//! never duplicate, is vault-id bound, and does not peer-sync. Vault locked
//! = honest error, commands do not create ghost state.

use crate::assistant::{clip, redact_key_shapes};
use inbharat_harness_core::{
    Capability, CapabilitySet, ConfirmationMode, Determinism, ErrorCode, ExecutionLevel, Failure,
    FailureClass, HarnessResult, SideEffect, Tool, ToolArguments, ToolContext, ToolManifest,
    ToolOutput, Value,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use unoone_vault_core::{Record, RecordType, Vault};

// ---------------------------------------------------------------------------
// Registry record (fixed record-id, provider-store pattern)
// ---------------------------------------------------------------------------

/// The registry is ONE vault record file with this fixed id — the same
/// singleton convention as the Google provider state, so a duplicate record
/// is impossible by construction and the record never syncs to other hosts
/// (a connected browser session is machine-local).
pub const WEB_CONN_RECORD_ID: &str = "7c1f5b21-8e44-4b57-9a3f-6d2c1e0a9f47";
pub const WEB_CONN_KIND: &str = "web_connection_registry";
pub const WEB_CONN_SCHEMA: u32 = 1;
const MAX_CONNECTIONS: usize = 64;
const RECORD_MAX_BYTES: usize = 1024 * 1024;
pub(crate) const VAULT_LOCKED_MSG: &str =
    "vault locked; website connections are paused until the vault is unlocked";
const WEB_EVENT: &str = "web-connections-changed";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ConnStatus {
    Opening,
    WaitingForLogin,
    Connected,
    NeedsVerification,
    ReconnectRequired,
    Disconnected,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLevel {
    /// Site-specific authenticated-content evidence was observed live.
    Verified,
    /// The user confirmed they are signed in (weak/absent auto evidence).
    UserConfirmed,
    /// Nothing verified yet.
    None,
}

/// One browser-login connection. Secrets never live here: an account name is
/// recorded only when it is genuinely displayed by the site's own evidence,
/// and the marker table never extracts one today (account stays unknown = the
/// honest default for a shared browser session).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WebConnection {
    pub id: String,
    pub service: String,
    pub display_name: String,
    pub canonical_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// "browser" — the only method this registry registers today.
    pub method: String,
    pub status: ConnStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_note: Option<String>,
    pub evidence: EvidenceLevel,
    /// Operations demonstrated while connected (e.g. "read" after a verified
    /// page extraction on this host). Nothing is claimed in advance.
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Per-connection background checking preference. Default false: opening
    /// a connection never silently enables monitoring.
    #[serde(default)]
    pub monitoring_enabled: bool,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WebConnRegistry {
    kind: String,
    schema: u32,
    vault_id: String,
    connections: Vec<WebConnection>,
    updated_at: String,
}

impl WebConnRegistry {
    fn fresh(vault_id: &str) -> Self {
        Self {
            kind: WEB_CONN_KIND.to_owned(),
            schema: WEB_CONN_SCHEMA,
            vault_id: vault_id.to_owned(),
            connections: Vec::new(),
            updated_at: chrono::Utc::now().to_rfc3339(),
        }
    }
}

/// Load the registry. NotFound → fresh; tombstoned / wrong-vault / oversized
/// → refused (retained, no reset) — exactly the provider-store discipline.
fn load_registry(vault: &mut Vault) -> Result<WebConnRegistry, String> {
    let vault_id = vault
        .vault_id()
        .ok_or_else(|| VAULT_LOCKED_MSG.to_owned())?
        .to_owned();
    let path = vault
        .vault_root()
        .join("VAULT/records")
        .join(format!("{WEB_CONN_RECORD_ID}.enc.json"));
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.is_file() || meta.len() > (4 * RECORD_MAX_BYTES) as u64 {
                return Err("Connection registry envelope invalid; retained without reset".into());
            }
            let (record, bytes) = vault
                .read_record(WEB_CONN_RECORD_ID)
                .map_err(|_| "Cannot authenticate connection registry; retained without reset")?;
            if record.tombstone || bytes.len() > RECORD_MAX_BYTES {
                return Err("Connection registry tombstoned or oversized; retained".into());
            }
            let registry: WebConnRegistry = serde_json::from_slice(&bytes)
                .map_err(|_| "Connection registry malformed; retained".to_string())?;
            if registry.kind != WEB_CONN_KIND
                || registry.schema != WEB_CONN_SCHEMA
                || registry.vault_id != vault_id
                || registry.connections.len() > MAX_CONNECTIONS
            {
                return Err("Connection registry version/binding/bound mismatch; retained".into());
            }
            Ok(registry)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(WebConnRegistry::fresh(&vault_id)),
        Err(_) => Err("Connection registry inaccessible; no reset".into()),
    }
}

/// Same-record rewrite (update semantics); caps re-checked on save.
fn save_registry(vault: &mut Vault, registry: &WebConnRegistry) -> Result<(), String> {
    let bytes = serde_json::to_vec(registry).map_err(|e| format!("Registry encode failed: {e}"))?;
    if bytes.len() > RECORD_MAX_BYTES || registry.connections.len() > MAX_CONNECTIONS {
        return Err("Connection registry bound reached; nothing evicted".into());
    }
    let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
    record.record_id = WEB_CONN_RECORD_ID.into();
    vault
        .write_record(record, &bytes)
        .map_err(|e| format!("Connection registry write failed: {e}"))
}

// ---------------------------------------------------------------------------
// Well-known services + login evidence (pure, unit-tested)
// ---------------------------------------------------------------------------

/// A site profile: how to resolve its name, where its login flow lives, and
/// what text honestly distinguishes a login screen from authenticated
/// content. Markers are conservative English-UI heuristics: Strong evidence
/// is only ever recorded when a marker is SIGHTED; host-only matches degrade
/// to Weak (the user confirms with one click). A site without any logged-in
/// marker relies on `host_is_strong` (login lives on a different host) or on
/// the user's confirmation.
struct SiteProfile {
    service: &'static str,
    display: &'static str,
    entry_url: &'static str,
    /// Host suffixes of the AUTHENTICATED site surface.
    hosts: &'static [&'static str],
    /// Aliases accepted for resolution (lowercase).
    aliases: &'static [&'static str],
    /// Substrings that appear on the logged-OUT screen (login form / QR).
    logged_out_markers: &'static [&'static str],
    /// Substrings that appear on authenticated content.
    logged_in_markers: &'static [&'static str],
    /// True when the login flow lives on a DIFFERENT host than this entry
    /// host, so reaching the entry host itself is already strong evidence
    /// (e.g. mail.google.com redirects to accounts.google.com when logged out).
    host_is_strong: bool,
}

const SITES: &[SiteProfile] = &[
    SiteProfile {
        service: "notion",
        display: "Notion",
        entry_url: "https://www.notion.so",
        hosts: &["notion.so", "notion.site", "notion.com"],
        aliases: &["notion"],
        logged_out_markers: &[
            "continue with google",
            "continue with email",
            "log in",
            "sign up",
            "create your account",
        ],
        logged_in_markers: &["new page"],
        host_is_strong: false,
    },
    SiteProfile {
        service: "gmail",
        display: "Gmail",
        entry_url: "https://mail.google.com",
        hosts: &["mail.google.com"],
        aliases: &["gmail", "google mail"],
        logged_out_markers: &[
            "sign in",
            "to continue to gmail",
            "choose an account",
            "not your computer",
        ],
        logged_in_markers: &["compose"],
        host_is_strong: true,
    },
    SiteProfile {
        service: "whatsapp",
        display: "WhatsApp Web",
        entry_url: "https://web.whatsapp.com",
        hosts: &["web.whatsapp.com"],
        aliases: &["whatsapp", "whatsapp web"],
        logged_out_markers: &[
            "use whatsapp on your computer",
            "scan the qr",
            "to use whatsapp",
            "link with your phone",
        ],
        // The logged-in UI's chat-list text is not stable enough to claim
        // Strong automatically: a linked session degrades to Weak and the
        // user confirms. Honest, and matches the brief.
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "youtube",
        display: "YouTube",
        entry_url: "https://www.youtube.com",
        hosts: &["youtube.com", "m.youtube.com", "music.youtube.com"],
        aliases: &["youtube", "yt"],
        logged_out_markers: &["sign in"],
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "x",
        display: "X (Twitter)",
        entry_url: "https://x.com",
        hosts: &["x.com", "twitter.com", "mobile.x.com"],
        aliases: &["x", "twitter"],
        logged_out_markers: &["sign in", "sign up", "log in"],
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "linkedin",
        display: "LinkedIn",
        entry_url: "https://www.linkedin.com",
        hosts: &["linkedin.com"],
        aliases: &["linkedin"],
        logged_out_markers: &["sign in", "join now"],
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "instagram",
        display: "Instagram",
        entry_url: "https://www.instagram.com",
        hosts: &["instagram.com"],
        aliases: &["instagram"],
        logged_out_markers: &["log in", "sign up", "don't have an account"],
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "github",
        display: "GitHub",
        entry_url: "https://github.com",
        hosts: &["github.com"],
        aliases: &["github"],
        logged_out_markers: &["sign in to github", "sign up"],
        logged_in_markers: &["your repositories"],
        host_is_strong: false,
    },
    SiteProfile {
        service: "facebook",
        display: "Facebook",
        entry_url: "https://www.facebook.com",
        hosts: &["facebook.com"],
        aliases: &["facebook", "fb"],
        logged_out_markers: &[
            "log in to facebook",
            "create a new account",
            "forgot password",
        ],
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "reddit",
        display: "Reddit",
        entry_url: "https://www.reddit.com",
        hosts: &["reddit.com", "old.reddit.com"],
        aliases: &["reddit"],
        logged_out_markers: &["log in", "sign up"],
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "outlook",
        display: "Outlook",
        entry_url: "https://outlook.live.com",
        hosts: &["outlook.live.com", "outlook.office.com"],
        aliases: &["outlook", "outlook mail"],
        logged_out_markers: &["sign in", "sign up now"],
        logged_in_markers: &[],
        host_is_strong: false,
    },
    SiteProfile {
        service: "chatgpt",
        display: "ChatGPT",
        entry_url: "https://chatgpt.com",
        hosts: &["chatgpt.com", "chat.openai.com"],
        aliases: &["chatgpt"],
        logged_out_markers: &["log in", "sign up for free"],
        logged_in_markers: &[],
        host_is_strong: false,
    },
];

/// `mail` is a real-world ambiguity (Gmail? Outlook?) — the only alias-level
/// disambiguation we pre-empt; everything else resolves by exact alias.
const AMBIGUOUS_ALIASES: &[(&str, &[&str])] = &[("mail", &["gmail", "outlook"])];

/// Result of resolving what the user asked to open. Ambiguous asks instead
/// of guessing a login destination (brief §2).
#[derive(Debug)]
pub(crate) enum Resolution {
    /// Index into SITES.
    Known(usize),
    /// A validated HTTPS URL for an unfamiliar site (normalised).
    Url(String),
    Ambiguous(Vec<&'static str>),
    Invalid(String),
}

/// Extract a lowercase host from a URL without a full URL parser (the
/// browser lane already runs the real `validate_navigation_url` before any
/// navigation; this is only for evidence/association matching).
fn url_host(url: &str) -> String {
    let rest = url.trim();
    let rest = match rest.find("://") {
        Some(idx) => &rest[idx + 3..],
        None => rest,
    };
    let rest = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let rest = rest.split('@').next_back().unwrap_or(rest);
    let host = rest.split(':').next().unwrap_or(rest);
    host.trim_end_matches('.').to_ascii_lowercase()
}

fn host_matches(host: &str, suffixes: &[&str]) -> bool {
    suffixes
        .iter()
        .any(|suffix| host == *suffix || host.ends_with(&format!(".{suffix}")))
}

fn text_matches<'a>(text: &str, markers: &[&'a str]) -> Option<&'a str> {
    let needle = text.to_ascii_lowercase();
    markers
        .iter()
        .find(|m| needle.contains(&m.to_string()))
        .copied()
}

pub(crate) fn resolve_target(input: &str) -> Resolution {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Resolution::Invalid("no website name or URL was given".to_owned());
    }
    let lowered = trimmed.to_ascii_lowercase();
    // Exact well-known alias first.
    for candidate in AMBIGUOUS_ALIASES {
        if lowered == *candidate.0 || lowered == format!("{}.com", candidate.0) {
            return Resolution::Ambiguous(candidate.1.to_vec());
        }
    }
    for (idx, site) in SITES.iter().enumerate() {
        if site.aliases.contains(&lowered.as_str())
            || site.service == lowered
            || lowered == format!("{}.com", site.service)
        {
            return Resolution::Known(idx);
        }
    }
    // Otherwise it must be a navigable URL/host; delegate the strict scheme
    // validation to the browser lane's own validator on the way out.
    if lowered.contains('.') {
        // A bare dotted host is upgraded to https by validate_navigation_url;
        // keep whatever the caller wrote (minus scheme-free trimming).
        Resolution::Url(trimmed.to_owned())
    } else {
        Resolution::Invalid(format!(
            "'{}' is not a site I can resolve. Give a well-known name (e.g. notion, gmail, whatsapp) or the full https:// URL.",
            clipped_words(trimmed)
        ))
    }
}

fn clipped_words(s: &str) -> String {
    clip(s, 60)
}

/// Login-evidence verdict for one probe of the live browser page.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LoginEvidence {
    /// Authenticated content observed (marker or host-rule).
    Strong { marker: String },
    /// On the site, but only a host match — cannot claim authentication.
    Weak,
    /// Not the target site, or the logged-out screen is visibly up.
    None { note: String },
}

fn evaluate_login_evidence(site: &SiteProfile, url: &str, page_text: &str) -> LoginEvidence {
    let host = url_host(url);
    if host.is_empty() || !host_matches(&host, site.hosts) {
        return LoginEvidence::None {
            note: format!("the browser is not on {} right now", site.display),
        };
    }
    // Positive authenticated-UI markers are sighted FIRST, deliberately: the
    // page text of an authenticated app can legitimately CONTAIN a
    // logged-out phrase inside its content (found live on 2026-10-20: a
    // Gmail inbox body quoting an email — "…used Sign in with Google to
    // sign in to Notion…" — matched the logged-out "sign in" marker and
    // demoted a genuinely-signed-in Gmail). A login screen never carries
    // authenticated-UI chrome, so the positive marker wins the contradiction.
    if let Some(marker) = text_matches(page_text, site.logged_in_markers) {
        return LoginEvidence::Strong {
            marker: marker.to_owned(),
        };
    }
    if let Some(marker) = text_matches(page_text, site.logged_out_markers) {
        return LoginEvidence::None {
            note: format!("the login screen appears to be up (matched '{marker}')"),
        };
    }
    if site.host_is_strong && page_text.trim().len() > 40 {
        return LoginEvidence::Strong {
            marker: format!("arrived on {} after signing in", site.display).to_owned(),
        };
    }
    LoginEvidence::Weak
}

fn site_by_service(service: &str) -> Option<&'static SiteProfile> {
    SITES.iter().find(|site| site.service == service)
}

/// Evaluate login evidence for a stored connection record — site profile when
/// the service is a known site, host-match-only when the user connected a
/// raw URL (never Strong; there are no positive markers to sight).
fn evaluate_for_connection(conn: &WebConnection, url: &str, page_text: &str) -> LoginEvidence {
    match site_by_service(&conn.service) {
        Some(site) => evaluate_login_evidence(site, url, page_text),
        None => {
            let host = url_host(&conn.canonical_url);
            let actual = url_host(url);
            if actual == host || actual.ends_with(&format!(".{host}")) {
                LoginEvidence::Weak
            } else {
                LoginEvidence::None {
                    note: format!("the browser is not on {host} right now"),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// State transitions (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Apply one evidence probe to a connection. Previous status matters:
/// a strong logged-OUT signal flips a Connected connection to
/// ReconnectRequired (record kept); Weak only ever degrades nothing.
/// Bare words that carry no screen identity on their own: they appear inside
/// ordinary page content (an email quoting "sign in with", a video title,
/// a help link) as well as on login screens, so a hit proves the login
/// screen is up for NOTHING. Multi-word screen phrases (QR prompts, account
/// choosers, service-specific forms) are the strong ones.
const GENERIC_LOGGED_OUT_WORDS: &[&str] = &[
    "sign in",
    "sign up",
    "log in",
    "join now",
    "create your account",
    "create a new account",
    "don't have an account",
    "forgot password",
];

/// True when a connection's host rule covers the given page host (known-site
/// profiles use their own host list; raw-URL connections match their own
/// host or a subdomain of it). Shared by the browser-activity receipt lane
/// and the sweep-side passive watch so both agree on "the browser is on this
/// site" — and unit-tested for known sites, bare URLs and subdomains.
pub(crate) fn connection_matches_host(conn: &WebConnection, host: &str) -> bool {
    if let Some(site) = site_by_service(&conn.service) {
        host_matches(host, site.hosts)
    } else {
        let conn_host = url_host(&conn.canonical_url);
        !conn_host.is_empty() && (host == conn_host || host.ends_with(&format!(".{conn_host}")))
    }
}

/// Pull the matched marker out of an evidence note shaped
/// "the login screen appears to be up (matched 'X')".
fn matched_marker_from_note(note: &str) -> Option<&str> {
    note.split("(matched '")
        .nth(1)
        .and_then(|rest| rest.split("')").next())
}

pub(crate) fn update_connection_from_evidence(
    conn: &mut WebConnection,
    evidence: &LoginEvidence,
    service: &str,
) {
    let now = chrono::Utc::now().to_rfc3339();
    match evidence {
        LoginEvidence::Strong { marker } => {
            conn.status = ConnStatus::Connected;
            conn.evidence = EvidenceLevel::Verified;
            conn.last_verified = Some(now);
            conn.status_note = Some(format!("login evidence sighted live: {marker}"));
        }
        LoginEvidence::Weak => {
            match conn.status {
                ConnStatus::Connected => {
                    // A weak probe never demotes a Strong/user-confirmed
                    // connection; a Connected one that merely shows a page
                    // stays connected.
                }
                _ => {
                    conn.status = ConnStatus::NeedsVerification;
                    conn.status_note = Some(
                        "on the site, but authentication could not be confirmed automatically — confirm below if you are signed in".to_owned(),
                    );
                }
            }
        }
        LoginEvidence::None { note } => {
            // A logged-out screen while previously connected = reconnect
            // needed; the record and its history are preserved. Only UN-
            // ambiguous screen phrases may demote: the brief requires strong
            // logged-out evidence for reconnect_required, and a generic
            // word ("sign in" inside an email body) sighted anywhere in
            // 10 KB of authenticated page text is not strong — a false
            // "signed out" claim is exactly the dishonesty this lane exists
            // to prevent. A genuinely-expired session resurfaces honestly
            // via the Open journey's weak-on-reopen wording instead.
            let was_connected =
                matches!(conn.status, ConnStatus::Connected) || conn.last_verified.is_some();
            let demoting_marker = matched_marker_from_note(note)
                .map(|marker| {
                    !GENERIC_LOGGED_OUT_WORDS
                        .iter()
                        .any(|w| w.eq_ignore_ascii_case(marker))
                })
                .unwrap_or(true);
            if note.contains("login screen") && was_connected && demoting_marker {
                conn.status = ConnStatus::ReconnectRequired;
                conn.evidence = EvidenceLevel::None;
                conn.status_note = Some(format!(
                    "the {service} session appears signed out — reconnect to restore it"
                ));
            }
        }
    }
}

/// One connection-status transition observed by the sweep's passive probe.
/// `monitoring_enabled` is carried so the assistant can honor the user's
/// per-connection alert preference without re-reading the registry.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct WebConnEvent {
    pub connection_id: String,
    pub service: String,
    pub display_name: String,
    pub monitoring_enabled: bool,
    pub from_status: ConnStatus,
    pub to_status: ConnStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// What one passive watch probe saw. `vault_ok` distinguishes "no
/// connections registered" from "the vault was locked so nothing could be
/// read" — consumers must not report 0-connected while locked.
#[derive(Debug, Clone, Serialize, Default, PartialEq)]
pub struct WebWatchReport {
    pub events: Vec<WebConnEvent>,
    /// Registered connections currently reporting Connected.
    pub connected: usize,
    /// Registered connections.
    pub registered: usize,
    /// False when the vault was locked — counts carry NO information then.
    pub vault_ok: bool,
}

fn counts_only(vault_arc: &Arc<Mutex<Option<Vault>>>) -> WebWatchReport {
    let report = with_conn_vault(vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(WebWatchReport {
            connected: registry
                .connections
                .iter()
                .filter(|c| matches!(c.status, ConnStatus::Connected))
                .count(),
            registered: registry.connections.len(),
            ..Default::default()
        })
    });
    match report {
        Ok(report) => WebWatchReport {
            vault_ok: true,
            ..report
        },
        Err(_) => WebWatchReport::default(),
    }
}

/// Sweep-side passive connection watch (2026-10-31, universal integration):
/// observe what the shared browser ALREADY shows and update ONE registered
/// connection's status from it — never opening windows, never navigating,
/// never typing. The assistant sweep calls this so a signed-out flip (or a
/// successful re-sign-in) surfaces within the sweep interval for ANY site
/// the user registered — the webconn analogue of its mail / WhatsApp /
/// calendar eyes. Runs on the calling thread; callers must already be on a
/// blocking context (the page-text probe is a sync browser call).
pub fn webconn_watch(app: &AppHandle) -> WebWatchReport {
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    let browser = browser_arc(app);
    let Some((snapshot_url, _)) = live_session_snapshot(&browser) else {
        return counts_only(&vault_arc); // browser closed: nothing observable
    };
    // PASSIVITY GATE 1 (2026-10-31, owner-live-caught white browser): consult
    // the registry against the SNAPSHOT URL alone BEFORE any browser probe.
    // A weather/news page can never match a connection, so the watch must
    // open nothing for it — a probe reached the browser executor only when a
    // registered connection genuinely owns the open page.
    let host = url_host(&snapshot_url);
    let candidates: Vec<WebConnection> = with_conn_vault(&vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(registry
            .connections
            .iter()
            .filter(|conn| connection_matches_host(conn, &host))
            .cloned()
            .collect::<Vec<_>>())
    })
    .unwrap_or_default();
    if candidates.is_empty() {
        return counts_only(&vault_arc);
    }
    // PASSIVITY GATE 2: the snapshot can OUTLIVE its window (the owner closes
    // the page after a browsing run). ensure_session would then create a
    // fresh window — the exact white-browser defect this sweep reported
    // (2026-10-31, "later once all answers given it just launched a white
    // browser"). The watch is read-only by contract: skip the sweep when
    // the window is gone; the next interactive action cleans the stale
    // session itself. (Same liveness answer the login watcher relies on.)
    if !crate::browser::session_window_answers(app, &browser) {
        return counts_only(&vault_arc);
    }
    let Ok((probe_url, text)) = probe_page_text(app, &browser) else {
        return counts_only(&vault_arc); // page could not be read honestly
    };
    let url = if probe_url.is_empty() {
        snapshot_url
    } else {
        probe_url
    };
    // Evidence must bind to the page actually read: the probe may have landed
    // on a sibling host (the page navigated between snapshot and read), so
    // narrow the connection set to the FINAL url and drop the sweep if no
    // registered connection owns what we read.
    let host = url_host(&url);
    let candidates: Vec<WebConnection> = {
        let narrowed: Vec<WebConnection> = candidates
            .into_iter()
            .filter(|conn| connection_matches_host(conn, &host))
            .collect();
        if narrowed.is_empty() {
            return counts_only(&vault_arc);
        }
        narrowed
    };

    let mut events: Vec<WebConnEvent> = Vec::new();
    for conn in &candidates {
        let evidence = evaluate_for_connection(conn, &url, &text);
        // Project the transition WITHOUT touching disk first: the same pure
        // transition fn the interactive webconn.check uses decides the new
        // status, so the watch can never disagree with a check on identical
        // evidence. Only genuine status changes become events.
        let mut projected = conn.clone();
        update_connection_from_evidence(&mut projected, &evidence, &conn.service);
        if projected.status == conn.status {
            continue;
        }
        if apply_probe(&vault_arc, &conn.id, &evidence) {
            events.push(WebConnEvent {
                connection_id: conn.id.clone(),
                service: conn.service.clone(),
                display_name: conn.display_name.clone(),
                monitoring_enabled: conn.monitoring_enabled,
                from_status: conn.status.clone(),
                to_status: projected.status,
                note: projected.status_note.clone(),
            });
        }
    }
    let mut report = counts_only(&vault_arc);
    report.events = events;
    if !report.events.is_empty() {
        emit_change(app); // the connections chips update live
    }
    report
}

/// Insert-or-update by service (browser profile is shared, so ONE connection
/// per service is the honest model; mixing two accounts on one service is
/// refused rather than mixed).
fn upsert_connection(
    registry: &mut WebConnRegistry,
    conn: WebConnection,
) -> Result<Upserted, String> {
    if registry.connections.len() >= MAX_CONNECTIONS
        && !registry
            .connections
            .iter()
            .any(|c| c.service == conn.service)
    {
        return Err("the connection registry is full; disconnect something first".into());
    }
    if let Some(existing) = registry
        .connections
        .iter_mut()
        .find(|c| c.service == conn.service)
    {
        match (&existing.account, &conn.account) {
            (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b) => {
                return Err(format!(
                    "this browser profile already holds {}. A second account on the same service cannot be isolated with the shared browser profile — disconnect first if you meant to switch.",
                    clip(a, 80)
                ));
            }
            _ => {}
        }
        existing.display_name = conn.display_name;
        existing.status = conn.status;
        existing.status_note = conn.status_note;
        existing.evidence = conn.evidence.clone();
        existing.last_verified = conn
            .last_verified
            .clone()
            .or_else(|| existing.last_verified.clone());
        existing.canonical_url = conn.canonical_url.clone();
        return Ok(Upserted::Updated(existing.id.clone()));
    }
    let id = conn.id.clone();
    registry.connections.push(conn);
    Ok(Upserted::Added(id))
}

enum Upserted {
    Added(String),
    Updated(String),
}

// ---------------------------------------------------------------------------
// Managed state + vault access
// ---------------------------------------------------------------------------

pub struct WebConnState {
    /// The single canonical vault Arc shared by every vault consumer.
    pub vault: Arc<Mutex<Option<Vault>>>,
}

impl WebConnState {
    pub fn new(vault: Arc<Mutex<Option<Vault>>>) -> Self {
        Self { vault }
    }
}

fn with_conn_vault<T>(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    op: impl FnOnce(&mut Vault) -> Result<T, String>,
) -> Result<T, String> {
    let mut guard = match vault_arc.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(vault) = guard.as_mut().filter(|vault| vault.master_key().is_some()) else {
        return Err(VAULT_LOCKED_MSG.to_owned());
    };
    (op)(vault)
}

fn emit_change(app: &AppHandle) {
    let _ = app.emit(WEB_EVENT, ());
}

// ---------------------------------------------------------------------------
// Browser probing (wraps the existing browser lane)
// ---------------------------------------------------------------------------

fn browser_arc(app: &AppHandle) -> Arc<crate::browser::BrowserStateHolder> {
    app.state::<Arc<crate::browser::BrowserStateHolder>>()
        .inner()
        .clone()
}

/// Live-session look without opening anything: `(url, title)`.
fn live_session_snapshot(browser: &crate::browser::BrowserStateHolder) -> Option<(String, String)> {
    let session = browser.session.lock().ok()?.clone()?;
    let url = session.current_url?;
    Some((url, session.title.unwrap_or_default()))
}

/// Extract the current page text via the honest browser lane (reuses the same
/// typed-action executor the UI buttons and browser.act use). Runs on the
/// calling thread — callers must already be on a blocking context.
fn probe_page_text(
    app: &AppHandle,
    browser: &Arc<crate::browser::BrowserStateHolder>,
) -> Result<(String, String), String> {
    let result = crate::browser::browser_execute_sync(
        crate::browser::BrowserAction::ExtractPageText,
        false,
        app.clone(),
        Arc::clone(browser),
    )?;
    let text = result
        .data
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_owned();
    let url = result.current_url.clone().unwrap_or_default();
    Ok((url, text))
}

// ---------------------------------------------------------------------------
// Login watcher — bounded, per-connection
// ---------------------------------------------------------------------------

const LOGIN_WATCH_POLL_SECS: u64 = 3;
const LOGIN_WATCH_MAX_SECS: u64 = 600;

static LOGIN_WATCHERS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn spawn_login_watcher(app: AppHandle, connection_id: String) {
    {
        let mut watchers = match LOGIN_WATCHERS.lock() {
            Ok(w) => w,
            Err(poisoned) => poisoned.into_inner(),
        };
        if watchers.contains(&connection_id) {
            return; // one watcher per connection
        }
        watchers.insert(connection_id.clone());
    }
    let browser = browser_arc(&app);
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    std::thread::spawn(move || {
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_secs(LOGIN_WATCH_MAX_SECS) {
            std::thread::sleep(Duration::from_secs(LOGIN_WATCH_POLL_SECS));
            // Read the current record fresh every poll (the user may have
            // confirmed/disconnected meanwhile).
            let Some(conn) = with_conn_vault(&vault_arc, |vault| {
                let registry = load_registry(vault)?;
                Ok(registry
                    .connections
                    .into_iter()
                    .find(|c| c.id == connection_id))
            })
            .ok()
            .flatten() else {
                break; // vault locked or record vanished — stop quietly
            };
            if !matches!(conn.status, ConnStatus::WaitingForLogin) {
                break; // user confirmed / disconnected / vault moved it on
            }
            // Is the browser still alive at all?
            if !crate::browser::session_window_answers(&app, &browser) {
                update_note(&vault_arc, &connection_id, |conn| {
                    conn.status_note = Some(
                        "the browser window closed while waiting for the sign-in — use Open to try again".to_owned(),
                    );
                });
                break;
            }
            let probe = probe_page_text(&app, &browser);
            let Ok((url, text)) = probe else {
                continue; // transient eval failure — keep waiting
            };
            let evidence = evaluate_for_connection(&conn, &url, &text);
            let changed = apply_probe(&vault_arc, &connection_id, &evidence);
            if changed {
                emit_change(&app);
            }
            if matches!(evidence, LoginEvidence::Strong { .. }) {
                break;
            }
        }
        // Watch budget spent while still waiting: hand control back to the
        // user honestly instead of leaving the card silent. Confirm is honest
        // attestation; re-open re-probes live.
        let still_waiting = with_conn_vault(&vault_arc, |vault| {
            let registry = load_registry(vault)?;
            Ok(registry
                .connections
                .into_iter()
                .any(|c| c.id == connection_id && matches!(c.status, ConnStatus::WaitingForLogin)))
        })
        .unwrap_or(false);
        if still_waiting {
            update_note(&vault_arc, &connection_id, |conn| {
                conn.status_note = Some(
                    "we stopped watching after 10 minutes — if you have signed in, press Confirm sign-in; nothing is claimed without you or live evidence".to_owned(),
                );
            });
            emit_change(&app);
        }
        let mut watchers = match LOGIN_WATCHERS.lock() {
            Ok(w) => w,
            Err(poisoned) => poisoned.into_inner(),
        };
        watchers.remove(&connection_id);
    });
}

/// Apply one probe to a stored connection; true when the stored state changed.
fn apply_probe(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    connection_id: &str,
    evidence: &LoginEvidence,
) -> bool {
    with_conn_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        let Some(conn) = registry
            .connections
            .iter_mut()
            .find(|c| c.id == connection_id)
        else {
            return Ok(false);
        };
        let before = (conn.status.clone(), conn.evidence.clone());
        if matches!(conn.status, ConnStatus::Connected) && matches!(evidence, LoginEvidence::Weak) {
            return Ok(false);
        }
        update_connection_from_evidence(conn, evidence, &conn.service.clone());
        let after = (conn.status.clone(), conn.evidence.clone());
        if before == after {
            return Ok(false);
        }
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        save_registry(vault, &registry)?;
        Ok(true)
    })
    .unwrap_or(false)
}

fn update_note(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    connection_id: &str,
    edit: impl FnOnce(&mut WebConnection),
) {
    let _ = with_conn_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        if let Some(conn) = registry
            .connections
            .iter_mut()
            .find(|c| c.id == connection_id)
        {
            let now = chrono::Utc::now().to_rfc3339();
            edit(conn);
            registry.updated_at = now;
            save_registry(vault, &registry)?;
        }
        Ok::<(), String>(())
    });
}

// ---------------------------------------------------------------------------
// Core open/check/confirm/disconnect used by BOTH the commands and the tools
// ---------------------------------------------------------------------------

fn connection_view(conn: &WebConnection) -> serde_json::Value {
    serde_json::to_value(conn).unwrap_or(serde_json::Value::Null)
}

/// Open (or reopen) a website: resolve → navigate the shared browser lane →
/// probe → register/update honestly. The USER is the only one who ever
/// enters credentials; this function never types anything.
fn open_connection(
    app: &AppHandle,
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    source: &str,
) -> Result<(Option<WebConnection>, String), String> {
    let resolution = resolve_target(source);
    if let Resolution::Invalid(reason) = &resolution {
        return Err(reason.clone());
    }
    if let Resolution::Ambiguous(candidates) = &resolution {
        return Err(format!(
            "AMBIGUOUS: '{}' could mean {}. Ask which one.",
            clipped_words(source),
            candidates.join(", ")
        ));
    }
    // Resolve → display/url/profile.
    let (service, display, canonical_url, profile_kind) = match &resolution {
        Resolution::Known(idx) => {
            let site = &SITES[*idx];
            (
                site.service.to_owned(),
                site.display.to_owned(),
                site.entry_url.to_owned(),
                SiteKind::Profile(*idx),
            )
        }
        Resolution::Url(url) => {
            let normalized = crate::browser::validate_navigation_url(url)?;
            let host = url_host(&normalized);
            if host.is_empty() {
                return Err(format!("'{url}' has no host to open"));
            }
            (
                host.clone(),
                host.clone(),
                normalized.clone(),
                SiteKind::Url(host),
            )
        }
        Resolution::Ambiguous(_) | Resolution::Invalid(_) => unreachable!("handled above"),
    };

    // Register Opening FIRST (no ghost state: open fails honestly on a
    // locked vault before the browser moves).
    let (conn_id, existed) = with_conn_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        let entry = WebConnection {
            id: uuid::Uuid::new_v4().to_string(),
            service: service.clone(),
            display_name: display.clone(),
            canonical_url: canonical_url.clone(),
            account: None,
            method: "browser".to_owned(),
            status: ConnStatus::Opening,
            status_note: None,
            evidence: EvidenceLevel::None,
            capabilities: Vec::new(),
            monitoring_enabled: false,
            created_at: chrono::Utc::now().to_rfc3339(),
            last_verified: None,
            last_used: None,
        };
        let outcome = upsert_connection(&mut registry, entry)?;
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        save_registry(vault, &registry)?;
        let existed_by_outcome = matches!(outcome, Upserted::Updated(_));
        match outcome {
            Upserted::Added(id) | Upserted::Updated(id) => Ok((id, existed_by_outcome)),
        }
    })?;

    // Navigate the shared browser lane (opens the browser-workspace window
    // itself when none is open — the proven ensure_session path).
    let browser = browser_arc(app);
    let nav_result = crate::browser::browser_execute_sync(
        crate::browser::BrowserAction::Navigate {
            url: canonical_url.clone(),
        },
        false,
        app.clone(),
        Arc::clone(&browser),
    );
    let nav_result = match nav_result {
        Ok(result) => result,
        Err(error) => {
            update_note(vault_arc, &conn_id, |conn| {
                conn.status = ConnStatus::Error;
                conn.status_note = Some(clip(&error, 200));
            });
            emit_change(app);
            return Err(format!("Could not open {display}: {error}"));
        }
    };
    if !nav_result.success {
        update_note(vault_arc, &conn_id, |conn| {
            conn.status = ConnStatus::Error;
            conn.status_note = Some(clip(nav_result.user_message.as_str(), 200));
        });
        emit_change(app);
        return Err(format!(
            "Could not open {display}: {}",
            nav_result.user_message
        ));
    }

    // Probe the settled page. A RequiresReview cross-origin landing is normal
    // during federated login — never an error; the probe simply reports what
    // it sees.
    let (url, text) = probe_page_text(app, &browser)?;
    let evidence = match &profile_kind {
        SiteKind::Profile(idx) => evaluate_login_evidence(&SITES[*idx], &url, &text),
        SiteKind::Url(host) => {
            let actual = url_host(&url);
            if actual == *host || actual.ends_with(&format!(".{host}")) {
                LoginEvidence::Weak
            } else {
                LoginEvidence::None {
                    note: format!("the browser is not on {host} right now"),
                }
            }
        }
    };
    let final_status = match &evidence {
        LoginEvidence::Strong { marker } => {
            let note = format!("login evidence sighted live: {marker}");
            set_status(
                vault_arc,
                &conn_id,
                ConnStatus::Connected,
                Some(note),
                Some(EvidenceLevel::Verified),
            );
            ConnStatus::Connected
        }
        LoginEvidence::Weak => {
            let note =
                "waiting for you to sign in — the browser window is open on this page".to_owned();
            if existed {
                // An existing connection on this service: a Weak probe means
                // only "on the site, unproven" — NEVER a signed-out claim
                // (found live 2026-10-20: user connected www.linkedin.com by
                // URL, signed in, and a re-open landed here). Url-kind
                // connections are structurally Weak (host match only), so
                // demoting them on re-open would claim a sign-out that never
                // happened. Honest state: needs your confirmation.
                set_status(
                    vault_arc,
                    &conn_id,
                    ConnStatus::NeedsVerification,
                    Some("reopened in the browser but the sign-in could not be confirmed automatically — sign in in the browser window, then Check or Confirm".to_owned()),
                    None,
                );
                ConnStatus::NeedsVerification
            } else {
                set_status(
                    vault_arc,
                    &conn_id,
                    ConnStatus::WaitingForLogin,
                    Some(note),
                    None,
                );
                ConnStatus::WaitingForLogin
            }
        }
        LoginEvidence::None { note } => {
            set_status(
                vault_arc,
                &conn_id,
                ConnStatus::WaitingForLogin,
                Some(clip(&format!("waiting for your sign-in ({note})"), 240)),
                None,
            );
            ConnStatus::WaitingForLogin
        }
    };

    // Spawn the bounded login watcher for every live sign-in wait — profile
    // AND user-supplied-URL connections alike (found live 2026-10-20: a
    // www.linkedin.com URL connection stayed "Waiting for your sign-in"
    // forever with no watcher and no Confirm affordance).
    if matches!(final_status, ConnStatus::WaitingForLogin) {
        spawn_login_watcher(app.clone(), conn_id.clone());
    }

    let conn = with_conn_vault(vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(registry.connections.into_iter().find(|c| c.id == conn_id))
    })?;
    emit_change(app);
    let message = match final_status {
        ConnStatus::Connected => format!(
            "{display} is open; the login was verified with this site's own evidence and the connection is registered."
        ),
        ConnStatus::WaitingForLogin => format!(
            "{display} is open in the browser window. Sign in yourself now — never give me your credentials. I will register the connection when the sign-in is detected; you can also confirm it with a click."
        ),
        ConnStatus::ReconnectRequired => format!(
            "{display} is open but its saved sign-in could not be re-verified. Sign in in the browser window, then check or confirm the connection."
        ),
        _ => format!("{display} is open."),
    };
    Ok((conn, message))
}

#[derive(Clone)]
enum SiteKind {
    Profile(usize),
    Url(String),
}

fn set_status(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    conn_id: &str,
    status: ConnStatus,
    note: Option<String>,
    evidence: Option<EvidenceLevel>,
) {
    let _ = with_conn_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        if let Some(conn) = registry.connections.iter_mut().find(|c| c.id == conn_id) {
            conn.status = status.clone();
            conn.status_note = note;
            if let Some(evidence) = evidence {
                conn.evidence = evidence;
                conn.last_verified = Some(chrono::Utc::now().to_rfc3339());
            }
        }
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        save_registry(vault, &registry)
    });
}

/// Check a stored connection NOW: only reads the live page when the browser
/// is already on that site (never opens a window, never changes state on
/// weak signals).
fn check_connection(
    app: &AppHandle,
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    connection_id: &str,
) -> Result<(Option<WebConnection>, String), String> {
    let conn = with_conn_vault(vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(registry
            .connections
            .into_iter()
            .find(|c| c.id == connection_id))
    })?
    .ok_or_else(|| "no connection with that id".to_owned())?;

    let browser = browser_arc(app);
    let Some((current_url, _)) = live_session_snapshot(&browser) else {
        let message = format!(
            "{} is registered, but the browser is not open. Use Open to bring the site up and verify the sign-in.",
            conn.display_name
        );
        return Ok((Some(conn), message));
    };
    let (_, text) = probe_page_text(app, &browser)?;
    let evidence = evaluate_for_connection(&conn, &current_url, &text);
    match &evidence {
        LoginEvidence::Strong { marker } => {
            set_status(
                vault_arc,
                &conn.id,
                ConnStatus::Connected,
                Some(format!("login evidence sighted live: {marker}")),
                Some(EvidenceLevel::Verified),
            );
        }
        LoginEvidence::Weak => {
            // Honest: on-site but not proven. Only a not-yet-verified
            // connection moves to NeedsVerification.
            let target_id = conn.id.clone();
            with_conn_vault(vault_arc, |vault| {
                let mut registry = load_registry(vault)?;
                if let Some(conn) = registry.connections.iter_mut().find(|c| c.id == target_id) {
                    if !matches!(conn.status, ConnStatus::Connected) {
                        conn.status = ConnStatus::NeedsVerification;
                        conn.status_note = Some(
                            "on the site, but authentication could not be confirmed automatically — confirm below if you are signed in".to_owned(),
                        );
                    }
                    registry.updated_at = chrono::Utc::now().to_rfc3339();
                    save_registry(vault, &registry)?;
                }
                Ok::<(), String>(())
            })?;
        }
        LoginEvidence::None { .. } => {
            apply_probe(vault_arc, &conn.id, &evidence);
        }
    }
    let conn = with_conn_vault(vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(registry.connections.into_iter().find(|c| c.id == conn.id))
    })?;
    emit_change(app);
    let message = match (&conn, &evidence) {
        (Some(c), LoginEvidence::Strong { marker }) => format!(
            "{} login verified (evidence: {marker}).",
            c.display_name
        ),
        (Some(c), LoginEvidence::Weak) => format!(
            "{} is open on the right site; the sign-in could not be confirmed automatically. Confirm below if you are signed in.",
            c.display_name
        ),
        (Some(c), LoginEvidence::None { note }) => {
            format!("{}: {note}.", c.display_name)
        }
        _ => "checked".to_owned(),
    };
    Ok((conn, message))
}

fn confirm_connection(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    connection_id: &str,
) -> Result<Option<WebConnection>, String> {
    let conn = with_conn_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        let Some(conn) = registry
            .connections
            .iter_mut()
            .find(|c| c.id == connection_id)
        else {
            return Err("no connection with that id".to_owned());
        };
        conn.status = ConnStatus::Connected;
        conn.evidence = EvidenceLevel::UserConfirmed;
        conn.last_verified = Some(chrono::Utc::now().to_rfc3339());
        conn.status_note =
            Some("you confirmed the sign-in; no automatic evidence was sighted".to_owned());
        let snapshot = conn.clone();
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        save_registry(vault, &registry)?;
        Ok(Some(snapshot))
    })?;
    Ok(conn)
}

const DISCONNECT_NOTE: &str = "Disconnect removes this connection from UnoOne only. It does NOT sign the website out and does not revoke any access: the login lives in the shared browser profile. Sign out in the browser window on the site itself if you want the session gone.";

fn disconnect_connection(
    app: &AppHandle,
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    connection_id: &str,
) -> Result<Option<WebConnection>, String> {
    let removed = with_conn_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        let removed = registry
            .connections
            .iter()
            .find(|c| c.id == connection_id)
            .cloned();
        registry.connections.retain(|c| c.id != connection_id);
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        save_registry(vault, &registry)?;
        Ok(removed)
    })?;
    emit_change(app);
    Ok(removed)
}

/// Turn the per-connection signed-out watch on/off (user decision, never
/// default-on: opening a connection never silently enables monitoring).
fn set_monitoring(
    vault_arc: &Arc<Mutex<Option<Vault>>>,
    connection_id: &str,
    enabled: bool,
) -> Result<Option<WebConnection>, String> {
    with_conn_vault(vault_arc, |vault| {
        let mut registry = load_registry(vault)?;
        let snapshot = registry
            .connections
            .iter_mut()
            .find(|c| c.id == connection_id)
            .map(|c| {
                c.monitoring_enabled = enabled;
                c.clone()
            });
        if snapshot.is_some() {
            registry.updated_at = chrono::Utc::now().to_rfc3339();
            save_registry(vault, &registry)?;
        }
        Ok(snapshot)
    })
}

#[tauri::command]
pub fn web_conn_monitor(
    app: AppHandle,
    connection_id: String,
    enabled: bool,
) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    let conn = set_monitoring(&vault_arc, &clip(&connection_id, 64), enabled)?;
    emit_change(&app);
    let message = if enabled {
        "Monitoring on: when the browser lane sees you signed out of this site, the assistant records a reconnect item and alerts you (quiet hours and the alert cap still apply). No browsing is performed — only what the browser already shows is read."
    } else {
        "Monitoring off: this connection's status still updates from what the browser shows, but you will not be alerted when a sign-out is observed."
    };
    conn_response(conn, message)
}

/// Best-effort "demonstrated capability" receipt after a browser.act action
/// succeeded on a connection's site. `try_lock`: never waits on the vault,
/// never blocks the agent, never invents a capability.
pub(crate) fn note_browser_activity(app: &AppHandle, url: &str, capability: &str) {
    let Some(state) = app.try_state::<WebConnState>() else {
        return;
    };
    let vault_arc = state.inner().vault.clone();
    let Ok(mut guard) = vault_arc.try_lock() else {
        return;
    };
    let Some(vault) = guard.as_mut().filter(|v| v.master_key().is_some()) else {
        return;
    };
    let Ok(mut registry) = load_registry(vault) else {
        return;
    };
    let host = url_host(url);
    let mut changed = false;
    for conn in &mut registry.connections {
        if !connection_matches_host(conn, &host) {
            continue;
        }
        conn.last_used = Some(chrono::Utc::now().to_rfc3339());
        if matches!(conn.status, ConnStatus::Connected)
            && !conn.capabilities.iter().any(|c| c == capability)
        {
            conn.capabilities.push(capability.to_owned());
        }
        changed = true;
    }
    if changed {
        registry.updated_at = chrono::Utc::now().to_rfc3339();
        let _ = save_registry(vault, &registry);
    }
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

fn conn_response(conn: Option<WebConnection>, message: &str) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "connection": conn.map(|c| connection_view(&c)).unwrap_or(serde_json::Value::Null),
        "user_message": message,
    }))
}

#[tauri::command]
pub fn web_conn_list(app: AppHandle) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    let connections = with_conn_vault(&vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(registry
            .connections
            .iter()
            .map(connection_view)
            .collect::<Vec<_>>())
    })?;
    Ok(serde_json::json!({
        "connections": connections,
        "persistence": crate::browser::web_session_persistence_facts(),
        "watching": watching_ids(),
    }))
}

fn watching_ids() -> Vec<String> {
    match LOGIN_WATCHERS.lock() {
        Ok(w) => w.iter().cloned().collect(),
        Err(poisoned) => poisoned.into_inner().iter().cloned().collect(),
    }
}

#[tauri::command]
pub async fn web_conn_open(app: AppHandle, source: String) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    let app_handle = app.clone();
    let source_owned = clip(&source, 2048);
    let result = tauri::async_runtime::spawn_blocking(move || {
        open_connection(&app_handle, &vault_arc, &source_owned)
    })
    .await
    .map_err(|e| format!("Connection opener failed: {e}"))??;
    conn_response(result.0, &result.1)
}

#[tauri::command]
pub async fn web_conn_check(
    app: AppHandle,
    connection_id: String,
) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    let app_handle = app.clone();
    let id = clip(&connection_id, 64);
    let result = tauri::async_runtime::spawn_blocking(move || {
        check_connection(&app_handle, &vault_arc, &id)
    })
    .await
    .map_err(|e| format!("Connection checker failed: {e}"))??;
    conn_response(result.0, &result.1)
}

#[tauri::command]
pub fn web_conn_confirm(
    app: AppHandle,
    connection_id: String,
) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    let conn = confirm_connection(&vault_arc, &clip(&connection_id, 64))?;
    emit_change(&app);
    conn_response(conn, "Signed-in confirmed by you; the connection is registered as user-confirmed (not auto-verified).")
}

#[tauri::command]
pub fn web_conn_disconnect(
    app: AppHandle,
    connection_id: String,
) -> Result<serde_json::Value, String> {
    let vault_arc = app.state::<WebConnState>().inner().vault.clone();
    let conn = disconnect_connection(&app, &vault_arc, &clip(&connection_id, 64))?;
    Ok(serde_json::json!({
        "connection": conn.map(|c| connection_view(&c)).unwrap_or(serde_json::Value::Null),
        "user_message": DISCONNECT_NOTE,
    }))
}

// ---------------------------------------------------------------------------
// Agent tools (webconn.*) — the provider_tools pattern
// ---------------------------------------------------------------------------

const MAX_CONN_OUTPUT: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ConnKind {
    List,
    Open,
    Check,
}

/// Manifest facts per kind, free of any runtime handle so tests can assert on
/// them directly.
fn conn_manifest_descriptors(kind: ConnKind) -> (&'static str, String, &'static str) {
    match kind {
        ConnKind::List => (
            "webconn.list",
            "List the user's website connections (browser-login registrations): service, status, evidence level, verified capabilities and last-verified time. Honest empty list when none are connected; tells you the vault is locked when it is. Never contains credentials or session material.".to_owned(),
            r#"{"type":"object","properties":{},"additionalProperties":false}"#,
        ),
        ConnKind::Open => (
            "webconn.open",
            "Open a website in UnoOne's own browser window so the USER can sign in themselves: give a well-known name (notion, gmail, whatsapp, x, linkedin, github, chatgpt, ...) or a full https:// URL. Registers the connection when the login is verified with site-specific evidence; otherwise reports honestly that it is waiting for the user's sign-in (never guess a login destination when a name is ambiguous — ask). NEVER type credentials for anyone.".to_owned(),
            r#"{"type":"object","properties":{"site":{"type":"string"}},"required":["site"],"additionalProperties":false}"#,
        ),
        ConnKind::Check => (
            "webconn.check",
            "Re-verify one website connection right now by connection id (webconn.list returns the ids). Reads the live page ONLY if the browser is already on that site; never opens windows or changes state on weak signals. Reports connected / needs-verification / signed-out honestly.".to_owned(),
            r#"{"type":"object","properties":{"connection_id":{"type":"string"}},"required":["connection_id"],"additionalProperties":false}"#,
        ),
    }
}

pub(crate) fn conn_manifest(kind: ConnKind) -> ToolManifest {
    let (id, description, input_schema) = conn_manifest_descriptors(kind);
    ToolManifest {
        id: id.to_owned(),
        version: "1.0.0".to_owned(),
        description,
        input_schema: input_schema.to_owned(),
        output_schema: r#"{"type":"string"}"#.to_owned(),
        required_capabilities: CapabilitySet::from_slice(&[Capability::Network]),
        supported_levels: vec![ExecutionLevel::L1, ExecutionLevel::L2, ExecutionLevel::L3],
        determinism: Determinism::Idempotent,
        // open drives the shared browser lane (opens a visible window the
        // user watches) but performs no account write and enters no
        // credentials on anyone's behalf — the same risk class as opening a
        // page. Declared None so the personal lane can open a site for its
        // user without a dialog storm; the description says exactly what it
        // does.
        side_effect: match kind {
            ConnKind::Open => SideEffect::None,
            _ => SideEffect::Read,
        },
        confirmation: ConfirmationMode::Never,
        concurrency_safe: false,
        default_timeout: Duration::from_secs(90),
        max_output_bytes: MAX_CONN_OUTPUT,
        verification: "webconn-live-page-probe-v1".to_owned(),
        compensation: "none".to_owned(),
    }
}

/// Argument validation, free of any runtime handle (tests assert this fn).
fn validate_conn_args(kind: ConnKind, arguments: &ToolArguments) -> HarnessResult<()> {
    let allowed: &[&str] = match kind {
        ConnKind::List => &[],
        ConnKind::Open => &["site"],
        ConnKind::Check => &["connection_id"],
    };
    let tool_id = conn_manifest(kind).id;
    if arguments.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err(Failure::invalid(
            tool_id.as_str(),
            "tool call contains an unsupported argument",
        ));
    }
    match kind {
        ConnKind::Open => {
            let site = arguments.get("site").and_then(Value::as_str).unwrap_or("");
            if site.trim().is_empty() {
                return Err(Failure::invalid(
                    "webconn.open.site",
                    "site must be a non-empty name or https:// URL",
                ));
            }
            if site.len() > 512 {
                return Err(Failure::invalid(
                    "webconn.open.site",
                    "site must be at most 512 bytes",
                ));
            }
        }
        ConnKind::Check => {
            let id = arguments
                .get("connection_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            if id.trim().is_empty() || id.len() > 64 {
                return Err(Failure::invalid(
                    "webconn.check.connection_id",
                    "connection_id must be a non-empty string up to 64 bytes",
                ));
            }
        }
        ConnKind::List => {}
    }
    Ok(())
}

/// webconn.list execution, free of any runtime handle (tests assert the
/// honest locked-vault text and the empty-list text).
fn execute_conn_list(vault_arc: &Arc<Mutex<Option<Vault>>>) -> Result<String, String> {
    with_conn_vault(vault_arc, |vault| {
        let registry = load_registry(vault)?;
        Ok(registry
            .connections
            .iter()
            .map(connection_view)
            .collect::<Vec<_>>())
    })
    .map(|connections| serde_json::to_string(&connections).unwrap_or_else(|_| "[]".to_owned()))
}

/// Connector-status summary for the chat prompt rider (2026-11-04, owner
/// round): how many registered connections currently report Connected and
/// their services. Vault-locked / unreadable → Err (the rider caller shows
/// nothing rather than guessing).
pub(crate) fn connected_registry_summary(
    vault: &mut Vault,
) -> Result<(usize, Vec<String>), String> {
    let registry = load_registry(vault)?;
    let connected = registry
        .connections
        .iter()
        .filter(|conn| matches!(conn.status, ConnStatus::Connected))
        .map(|conn| conn.service.clone())
        .collect::<Vec<_>>();
    Ok((connected.len(), connected))
}

pub(crate) struct WebConnTool {
    manifest: ToolManifest,
    kind: ConnKind,
    app: AppHandle,
    vault: Arc<Mutex<Option<Vault>>>,
}

impl WebConnTool {
    pub(crate) fn new(kind: ConnKind, app: AppHandle, vault: Arc<Mutex<Option<Vault>>>) -> Self {
        Self {
            manifest: conn_manifest(kind),
            kind,
            app,
            vault,
        }
    }
}

impl Tool for WebConnTool {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn validate_arguments(&self, arguments: &ToolArguments) -> HarnessResult<()> {
        validate_conn_args(self.kind, arguments)
    }

    fn execute(
        &self,
        arguments: &ToolArguments,
        context: &ToolContext<'_>,
    ) -> HarnessResult<ToolOutput> {
        context.cancel.check("webconn.tool")?;
        let outcome: Result<String, String> = match self.kind {
            ConnKind::List => {
                let vault_arc = self.vault.clone();
                execute_conn_list(&vault_arc)
            }
            ConnKind::Open => {
                let site = arguments
                    .get("site")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let app = self.app.clone();
                let vault_arc = self.vault.clone();
                open_connection(&app, &vault_arc, &site).map(|(conn, message)| {
                    let view = conn
                        .map(|c| connection_view(&c))
                        .unwrap_or(serde_json::Value::Null);
                    let _ = app.emit(WEB_EVENT, ());
                    format!(
                        "{}\n{}",
                        message,
                        serde_json::to_string(&view).unwrap_or_default()
                    )
                })
            }
            ConnKind::Check => {
                let id = arguments
                    .get("connection_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let app = self.app.clone();
                let vault_arc = self.vault.clone();
                check_connection(&app, &vault_arc, &id).map(|(conn, message)| {
                    let view = conn
                        .map(|c| connection_view(&c))
                        .unwrap_or(serde_json::Value::Null);
                    format!(
                        "{}\n{}",
                        message,
                        serde_json::to_string(&view).unwrap_or_default()
                    )
                })
            }
        };
        let text = match outcome {
            Ok(text) => text,
            Err(message)
                if message.contains("vault locked")
                    || message.contains("AMBIGUOUS")
                    || message.contains("UNCONFIGURED") =>
            {
                // Honest guidance the model should relay to the person, not
                // a broken-looking failure.
                message
            }
            Err(message) => {
                let message = clip(&redact_key_shapes(&message), 400);
                return Err(Failure::new(
                    ErrorCode::ToolFailed,
                    FailureClass::Execution,
                    self.manifest.id.as_str(),
                    message,
                ));
            }
        };
        let text = clip(&text, MAX_CONN_OUTPUT);
        Ok(ToolOutput {
            value: Value::String(text.clone()),
            model_content: text,
            presentation: BTreeMap::from([("kind".to_owned(), "webconn".to_owned())]),
        })
    }
}

/// The three connection tools, registered on every tool-enabled lane like the
/// mail./calendar. family (exposure follows the lane's capability set).
pub(crate) fn web_conn_tools(
    app: AppHandle,
    vault: Arc<Mutex<Option<Vault>>>,
) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(WebConnTool::new(
            ConnKind::List,
            app.clone(),
            Arc::clone(&vault),
        )) as Arc<dyn Tool>,
        Arc::new(WebConnTool::new(
            ConnKind::Open,
            app.clone(),
            Arc::clone(&vault),
        )) as Arc<dyn Tool>,
        Arc::new(WebConnTool::new(ConnKind::Check, app, Arc::clone(&vault))) as Arc<dyn Tool>,
    ]
}

// Historical metadata only. No browser state, account identifier, login probe,
// URL path, query or note belongs in this view.
fn local_site_view(c: &WebConnection, epoch: u64) -> serde_json::Value {
    use sha2::{Digest, Sha256};
    let revision = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(epoch, c)).expect("connection serializes"))
    );
    serde_json::json!({"revision":revision,"site":clip(&url_host(&c.canonical_url),253),
        "status":c.status,"evidence":c.evidence,"created":c.created_at,
        "verified":c.last_verified,"used":c.last_used,"monitor":c.monitoring_enabled})
}

fn change_local_site(
    registry: &mut WebConnRegistry,
    epoch: u64,
    revision: &str,
    action: &str,
    confirmed: bool,
) -> Result<(), String> {
    if !confirmed || revision.is_empty() {
        return Err("Confirm one local change".into());
    }
    let index = registry
        .connections
        .iter()
        .position(|c| local_site_view(c, epoch)["revision"] == revision)
        .ok_or("Record changed; review again")?;
    match action {
        "revoke" if registry.connections[index].monitoring_enabled => {
            registry.connections[index].monitoring_enabled = false
        }
        "remove" => {
            registry.connections.remove(index);
        }
        _ => return Err("Unsupported local change".into()),
    }
    registry.updated_at = chrono::Utc::now().to_rfc3339();
    Ok(())
}

#[tauri::command]
pub async fn web_conn_local_review(
    window: tauri::WebviewWindow,
    app: AppHandle,
    action: String,
    confirmed: bool,
    revision: String,
) -> Result<Vec<serde_json::Value>, String> {
    use std::sync::atomic::Ordering;
    if window.label() != "main" {
        return Err("Main window only".into());
    }
    let desktop = app.state::<crate::DesktopVaultState>();
    let epoch = desktop.lock_epoch.load(Ordering::SeqCst);
    let vault_arc = desktop.vault.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = with_conn_vault(&vault_arc, |vault| {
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
            let mut registry = load_registry(vault)?;
            if action != "review" {
                change_local_site(&mut registry, epoch, &revision, &action, confirmed)?;
                if !current() {
                    return Err("Vault changed".into());
                }
                save_registry(vault, &registry)?;
            }
            let rows = registry
                .connections
                .iter()
                .map(|c| local_site_view(c, epoch))
                .collect::<Vec<_>>();
            if !current() {
                return Err("Vault changed".into());
            }
            Ok(rows)
        })?;
        if action != "review" {
            emit_change(&app);
        }
        Ok(result)
    })
    .await
    .map_err(|_| "Local registry worker unavailable")?
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- resolution ---------------------------------------------------------

    #[test]
    fn well_known_names_resolve_to_their_sites() {
        for (input, service) in [
            ("notion", "notion"),
            ("Notion", "notion"),
            (" gmail ", "gmail"),
            ("whatsapp", "whatsapp"),
            ("WhatsApp Web", "whatsapp"),
            ("twitter", "x"),
            ("x", "x"),
            ("github.com", "github"),
            ("chatgpt", "chatgpt"),
        ] {
            match resolve_target(input) {
                Resolution::Known(idx) => {
                    assert_eq!(SITES[idx].service, service, "input '{input}'");
                }
                other => panic!("'{input}' must resolve to {service}, got {other:?}"),
            }
        }
    }

    #[test]
    fn ambiguous_names_ask_instead_of_guessing() {
        match resolve_target("mail") {
            Resolution::Ambiguous(candidates) => {
                assert!(candidates.contains(&"gmail"));
                assert!(candidates.contains(&"outlook"));
            }
            other => panic!("'mail' must be ambiguous, got {other:?}"),
        }
    }

    #[test]
    fn unknown_non_dotted_names_are_invalid_with_guidance() {
        match resolve_target("how do i bake bread") {
            Resolution::Invalid(reason) => {
                assert!(reason.contains("well-known"), "reason: {reason}");
            }
            other => panic!("must be invalid, got {other:?}"),
        }
    }

    #[test]
    fn dotted_hosts_and_full_urls_resolve_to_url() {
        match resolve_target("example.com") {
            Resolution::Url(url) => assert!(url.contains("example.com")),
            other => panic!("dotted host must resolve to a URL, got {other:?}"),
        }
        match resolve_target("https://example.com/") {
            Resolution::Url(url) => assert_eq!(url, "https://example.com/"),
            other => panic!("full URL must resolve as-is, got {other:?}"),
        }
    }

    #[test]
    fn unsafe_or_empty_targets_are_refused() {
        assert!(matches!(resolve_target(""), Resolution::Invalid(_)));
        assert!(matches!(resolve_target("   "), Resolution::Invalid(_)));
    }

    // -- evidence -----------------------------------------------------------

    fn site(service: &str) -> &'static SiteProfile {
        site_by_service(service).expect("known service")
    }

    #[test]
    fn login_screens_are_never_login_evidence() {
        let whatsapp = site("whatsapp");
        let evidence = evaluate_login_evidence(
            whatsapp,
            "https://web.whatsapp.com/",
            "Use WhatsApp on your computer. Scan the QR code with your phone.",
        );
        assert!(
            matches!(evidence, LoginEvidence::None { .. }),
            "{evidence:?}"
        );

        let notion = site("notion");
        let evidence = evaluate_login_evidence(
            notion,
            "https://www.notion.so/login",
            "Log in or continue with Google. New to Notion? Sign up.",
        );
        assert!(
            matches!(evidence, LoginEvidence::None { .. }),
            "{evidence:?}"
        );
    }

    #[test]
    fn pages_off_the_target_host_are_not_evidence() {
        // Federated login: a Google account page is Notion evidence for NOTHING.
        let evidence = evaluate_login_evidence(
            site("notion"),
            "https://accounts.google.com/v3/signin/identifier",
            "Choose an account to continue to Notion",
        );
        assert!(
            matches!(evidence, LoginEvidence::None { .. }),
            "{evidence:?}"
        );
        // And a Notion login page proves nothing about Gmail.
        let evidence = evaluate_login_evidence(
            site("gmail"),
            "https://www.notion.so/login",
            "Continue with Google",
        );
        assert!(
            matches!(evidence, LoginEvidence::None { .. }),
            "{evidence:?}"
        );
    }

    #[test]
    fn gmail_entry_host_after_signin_is_strong() {
        let evidence = evaluate_login_evidence(
            site("gmail"),
            "https://mail.google.com/mail/u/0/#inbox",
            "Google Gmail Inbox Compose something new 47 unread",
        );
        assert!(
            matches!(evidence, LoginEvidence::Strong { .. }),
            "{evidence:?}"
        );
        // The same host showing the sign-in interstitial is explicitly NOT.
        let evidence = evaluate_login_evidence(
            site("gmail"),
            "https://accounts.google.com/o/oauth2/continue",
            "Sign in to continue to Gmail",
        );
        assert!(
            matches!(evidence, LoginEvidence::None { .. }),
            "{evidence:?}"
        );
    }

    #[test]
    fn inbox_email_content_quoting_signin_never_fabricates_a_login_screen() {
        // Found live 2026-10-20: the Gmail inbox body quoted a Notion email —
        // "…You used Sign in with Google to sign in to Notion…" — deep inside
        // 14 KB of authenticated page text. The positive authenticated-UI
        // marker must outrank the content-embedded logged-out phrase.
        let text = "Using Gmail with screen readers ~ Search ~ Compose ~ Labels ~ Inbox ~ \
                    27,382 ~ Starred ~ Snoozed ~ Important ~ Sent ~ Drafts ~ \
                    InBharat — You're receiving this email because you used Sign in with \
                    Google to sign in to Notion on October 20 at 12:08 AM.";
        let evidence = evaluate_login_evidence(
            site("gmail"),
            "https://mail.google.com/mail/u/0/#inbox",
            text,
        );
        assert!(
            matches!(evidence, LoginEvidence::Strong { .. }),
            "an authenticated inbox quoting 'sign in' in email content must stay logged-in evidence, got {evidence:?}"
        );
    }

    #[test]
    fn a_generic_word_hit_never_demotes_a_verified_connection() {
        // A bare "sign in" found in page content is ambiguous — it may be an
        // email quote. reconnect_required demands STRONG logged-out evidence.
        let mut conn = waiting_conn();
        conn.status = ConnStatus::Connected;
        conn.evidence = EvidenceLevel::Verified;
        conn.last_verified = Some("2026-10-20T00:00:00Z".to_owned());
        update_connection_from_evidence(
            &mut conn,
            &LoginEvidence::None {
                note: "the login screen appears to be up (matched 'sign in')".to_owned(),
            },
            "youtube",
        );
        assert_eq!(
            conn.status,
            ConnStatus::Connected,
            "a generic word must not claim signed-out"
        );
        assert_eq!(conn.evidence, EvidenceLevel::Verified);
    }

    #[test]
    fn url_connections_evaluate_host_match_weak_and_offhost_none() {
        // A user-supplied URL connection (like the live www.linkedin.com
        // case) has no site profile: on-host is Weak, never Strong, and
        // off-host is an honest None note.
        let mut conn = waiting_conn();
        conn.service = "www.linkedin.com".to_owned();
        conn.canonical_url = "https://www.linkedin.com/".to_owned();
        let evidence = evaluate_for_connection(&conn, "https://www.linkedin.com/feed/", "LinkedIn");
        assert!(
            matches!(evidence, LoginEvidence::Weak),
            "on-host URL match is Weak, got {evidence:?}"
        );
        let evidence = evaluate_for_connection(&conn, "https://mail.google.com/mail/", "Gmail");
        assert!(
            matches!(evidence, LoginEvidence::None { ref note } if note.contains("linkedin.com")),
            "off-host URL probe is None with an honest note, got {evidence:?}"
        );
        // Profile connections still evaluate through the site's markers.
        let site_conn = waiting_conn();
        let evidence = evaluate_for_connection(
            &site_conn,
            "https://web.whatsapp.com/",
            "Use WhatsApp on your computer. Scan the QR code.",
        );
        assert!(
            matches!(evidence, LoginEvidence::None { .. }),
            "QR screen stays logged-out evidence, got {evidence:?}"
        );
    }

    #[test]
    fn host_only_matches_are_weak_on_non_strong_sites() {
        let evidence = evaluate_login_evidence(
            site("whatsapp"),
            "https://web.whatsapp.com/",
            "WhatsApp Web chats",
        );
        assert_eq!(evidence, LoginEvidence::Weak);
        let evidence = evaluate_login_evidence(
            site("notion"),
            "https://www.notion.so/My-Workspace-1234",
            "My Workspace — some authenticated notion page without the sidebar marker",
        );
        assert_eq!(evidence, LoginEvidence::Weak);
    }

    #[test]
    fn sighted_logged_in_markers_are_strong() {
        let evidence = evaluate_login_evidence(
            site("github"),
            "https://github.com/",
            "Your repositories Settings Explore Sign out",
        );
        assert!(
            matches!(evidence, LoginEvidence::Strong { .. }),
            "{evidence:?}"
        );
    }

    // -- transitions --------------------------------------------------------

    fn waiting_conn() -> WebConnection {
        WebConnection {
            id: "c-1".to_owned(),
            service: "whatsapp".to_owned(),
            display_name: "WhatsApp Web".to_owned(),
            canonical_url: "https://web.whatsapp.com".to_owned(),
            account: None,
            method: "browser".to_owned(),
            status: ConnStatus::WaitingForLogin,
            status_note: None,
            evidence: EvidenceLevel::None,
            capabilities: vec![],
            monitoring_enabled: false,
            created_at: "2026-10-19T00:00:00Z".to_owned(),
            last_verified: None,
            last_used: None,
        }
    }

    #[test]
    fn strong_evidence_connects_and_stamps_verification() {
        let mut conn = waiting_conn();
        update_connection_from_evidence(
            &mut conn,
            &LoginEvidence::Strong {
                marker: "compose".to_owned(),
            },
            "gmail",
        );
        assert_eq!(conn.status, ConnStatus::Connected);
        assert_eq!(conn.evidence, EvidenceLevel::Verified);
        assert!(conn.last_verified.is_some());
    }

    #[test]
    fn weak_evidence_only_holds_a_not_yet_verified_connection() {
        let mut conn = waiting_conn();
        update_connection_from_evidence(&mut conn, &LoginEvidence::Weak, "whatsapp");
        assert_eq!(conn.status, ConnStatus::NeedsVerification);
        // A user-confirmed connection is NEVER demoted by a weak probe.
        let mut confirmed = waiting_conn();
        confirmed.status = ConnStatus::Connected;
        confirmed.evidence = EvidenceLevel::UserConfirmed;
        confirmed.last_verified = Some("2026-10-19T00:00:00Z".to_owned());
        update_connection_from_evidence(&mut confirmed, &LoginEvidence::Weak, "whatsapp");
        assert_eq!(confirmed.status, ConnStatus::Connected);
        assert_eq!(confirmed.evidence, EvidenceLevel::UserConfirmed);
    }

    #[test]
    fn logged_out_screen_after_connection_requires_reconnect_and_keeps_the_record() {
        let mut conn = waiting_conn();
        conn.status = ConnStatus::Connected;
        conn.last_verified = Some("2026-10-19T00:00:00Z".to_owned());
        update_connection_from_evidence(
            &mut conn,
            &LoginEvidence::None {
                note: "the login screen appears to be up (matched 'scan the qr')".to_owned(),
            },
            "whatsapp",
        );
        assert_eq!(conn.status, ConnStatus::ReconnectRequired);
        assert!(conn.status_note.as_deref().unwrap().contains("reconnect"));
    }

    #[test]
    fn weak_and_page_loads_never_fabricate_verification() {
        let mut conn = waiting_conn();
        update_connection_from_evidence(&mut conn, &LoginEvidence::Weak, "whatsapp");
        assert_ne!(conn.evidence, EvidenceLevel::Verified);
        assert!(conn.last_verified.is_none());
    }

    // -- registry upsert / dedupe ------------------------------------------

    #[test]
    fn local_review_hides_private_fields_and_only_revokes_confirmed_record() {
        let mut c = waiting_conn();
        c.monitoring_enabled = true;
        c.account = Some("private".into());
        c.canonical_url = "https://example.org/private?private".into();
        let view = local_site_view(&c, 3);
        assert!(!view.to_string().contains("private"));
        let rev = view["revision"].as_str().unwrap();
        let mut r = registry_with(c);
        assert!(change_local_site(&mut r, 3, rev, "remove", false).is_err());
        assert!(change_local_site(&mut r, 2, rev, "remove", true).is_err());
        assert!(change_local_site(&mut r, 3, rev, "enable", true).is_err());
        change_local_site(&mut r, 3, rev, "revoke", true).unwrap();
        assert!(!r.connections[0].monitoring_enabled);
        assert!(change_local_site(&mut r, 3, rev, "remove", true).is_err());
        let current = local_site_view(&r.connections[0], 3);
        change_local_site(
            &mut r,
            3,
            current["revision"].as_str().unwrap(),
            "remove",
            true,
        )
        .unwrap();
        assert!(r.connections.is_empty());
    }

    fn registry_with(conn: WebConnection) -> WebConnRegistry {
        WebConnRegistry {
            kind: WEB_CONN_KIND.to_owned(),
            schema: WEB_CONN_SCHEMA,
            vault_id: "v".to_owned(),
            connections: vec![conn],
            updated_at: "2026-10-19T00:00:00Z".to_owned(),
        }
    }

    #[test]
    fn reopening_the_same_service_updates_and_never_duplicates() {
        let mut registry = registry_with(waiting_conn());
        let mut reopen = waiting_conn();
        reopen.id = "c-2".to_owned();
        reopen.status = ConnStatus::Connected;
        reopen.evidence = EvidenceLevel::UserConfirmed;
        reopen.last_verified = Some("2026-10-19T09:00:00Z".to_owned());
        let outcome = upsert_connection(&mut registry, reopen).expect("upsert");
        assert_eq!(registry.connections.len(), 1, "no duplicate record");
        assert!(matches!(outcome, Upserted::Updated(ref id) if id == "c-1"));
        assert_eq!(registry.connections[0].status, ConnStatus::Connected);
    }

    #[test]
    fn a_second_unknown_account_on_one_service_is_refused_not_mixed() {
        let mut existing = waiting_conn();
        existing.status = ConnStatus::Connected;
        existing.account = Some("owner@example.com".to_owned());
        let mut registry = registry_with(existing);
        let mut second = waiting_conn();
        second.id = "c-3".to_owned();
        second.account = Some("other@example.com".to_owned());
        assert!(upsert_connection(&mut registry, second).is_err());
        assert_eq!(registry.connections.len(), 1);
    }

    // -- host helper --------------------------------------------------------

    #[test]
    fn url_host_extracts_lcase_host_without_port_or_path() {
        assert_eq!(
            url_host("https://Web.WhatsApp.COM:443/x?y"),
            "web.whatsapp.com"
        );
        assert_eq!(url_host("http://user@GMAIL.com/mail/"), "gmail.com");
        assert_eq!(url_host("example.com"), "example.com");
        assert_eq!(url_host("https://www.notion.so."), "www.notion.so");
    }

    #[test]
    fn host_matches_accepts_subdomains_and_rejects_lookalikes() {
        assert!(host_matches("mail.google.com", &["mail.google.com"]));
        assert!(host_matches("mail.google.com", &["google.com"]));
        assert!(!host_matches("mail.google.com.evil.tld", &["google.com"]));
        assert!(!host_matches("notioneer.io", &["notion.so"]));
    }

    // -- tool manifests -----------------------------------------------------

    fn string_tool_args(pairs: &[(&str, &str)]) -> ToolArguments {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), Value::String((*value).to_owned())))
            .collect()
    }

    #[test]
    fn webconn_manifests_validate_and_are_read_or_harmless_open() {
        for kind in [ConnKind::List, ConnKind::Open, ConnKind::Check] {
            let manifest = conn_manifest(kind);
            assert!(manifest.validate().is_ok(), "{} must validate", manifest.id);
            assert!(
                manifest.required_capabilities.contains(Capability::Network),
                "{} must require Network",
                manifest.id
            );
            assert!(
                matches!(manifest.side_effect, SideEffect::Read | SideEffect::None),
                "{} must not claim a mutating side effect",
                manifest.id
            );
        }
    }

    #[test]
    fn webconn_arguments_reject_unknown_and_empty() {
        let open_k = ConnKind::Open;
        assert!(validate_conn_args(open_k, &string_tool_args(&[("site", "notion")])).is_ok());
        assert!(validate_conn_args(open_k, &string_tool_args(&[("site", " ")])).is_err());
        assert!(validate_conn_args(
            open_k,
            &string_tool_args(&[("site", "notion"), ("url", "x")])
        )
        .is_err());
        assert!(
            validate_conn_args(open_k, &string_tool_args(&[("site", &"a".repeat(512))])).is_ok()
        );
        assert!(
            validate_conn_args(open_k, &string_tool_args(&[("site", &"a".repeat(513))])).is_err()
        );
        let check_k = ConnKind::Check;
        assert!(validate_conn_args(
            check_k,
            &string_tool_args(&[("connection_id", &"a".repeat(64))])
        )
        .is_ok());
        assert!(validate_conn_args(
            check_k,
            &string_tool_args(&[("connection_id", &"a".repeat(65))])
        )
        .is_err());
        assert!(validate_conn_args(check_k, &string_tool_args(&[("connection_id", " ")])).is_err());
        let list_k = ConnKind::List;
        assert!(validate_conn_args(list_k, &string_tool_args(&[])).is_ok());
        assert!(validate_conn_args(list_k, &string_tool_args(&[("site", "x")])).is_err());
    }

    #[test]
    fn webconn_list_reports_a_locked_vault_honestly_without_secrets() {
        // No vault at all (Arc<Mutex<Option<Vault>>> = None): honest text,
        // never a Failure, and never cookie/token material.
        let text = execute_conn_list(&Arc::new(Mutex::new(None)))
            .err()
            .expect("locked vault is an honest error text for the tool to relay");
        assert!(text.contains("vault locked"), "text: {text}");
        assert!(!text.to_lowercase().contains("cookie"));
        assert!(!text.to_lowercase().contains("token"));
    }

    // -- registry round-trip against a REAL encrypted vault -----------------

    #[test]
    fn registry_round_trips_through_an_encrypted_vault_and_binds_to_its_id() {
        let root = std::env::temp_dir().join(format!(
            "unoone-webconn-vault-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("vault root");
        let result =
            unoone_vault_core::Vault::create(&root, b"registry-check-123").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&root).expect("open");
        vault.unlock(b"registry-check-123").expect("unlock");
        assert_eq!(vault.vault_id(), Some(result.vault_id.as_str()));

        // Save one connection, reload, and prove the values survive.
        let mut registry = load_registry(&mut vault).expect("fresh registry");
        let mut conn = waiting_conn();
        conn.status = ConnStatus::Connected;
        conn.evidence = EvidenceLevel::UserConfirmed;
        conn.capabilities = vec!["read".to_owned()];
        registry.connections.push(conn);
        save_registry(&mut vault, &registry).expect("save");

        let reloaded = load_registry(&mut vault).expect("reload");
        assert_eq!(reloaded.connections.len(), 1);
        assert_eq!(reloaded.connections[0].service, "whatsapp");
        assert_eq!(
            reloaded.connections[0].evidence,
            EvidenceLevel::UserConfirmed
        );
        assert_eq!(reloaded.connections[0].capabilities, vec!["read"]);
        // The record is a ContextSnapshot at the fixed id (same-record rewrite).
        let (record, _) = vault
            .read_record(WEB_CONN_RECORD_ID)
            .expect("record present");
        assert_eq!(record.record_type, RecordType::ContextSnapshot);
        assert_eq!(record.record_id, WEB_CONN_RECORD_ID);
        assert!(!record.tombstone);

        // A record bound to another vault id is refused (binding check).
        let root2 = std::env::temp_dir().join(format!(
            "unoone-webconn-vault-other-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root2).expect("vault root 2");
        unoone_vault_core::Vault::create(&root2, b"registry-check-456").expect("create 2");
        let mut vault2 = unoone_vault_core::Vault::open(&root2).expect("open 2");
        vault2.unlock(b"registry-check-456").expect("unlock 2");
        assert!(
            load_registry(&mut vault2).is_ok(),
            "a fresh vault starts empty"
        );
        // Copy the encrypted file across vaults → binding mismatch, retained.
        let src = root
            .join("VAULT/records")
            .join(format!("{WEB_CONN_RECORD_ID}.enc.json"));
        let dst = root2
            .join("VAULT/records")
            .join(format!("{WEB_CONN_RECORD_ID}.enc.json"));
        std::fs::copy(src, dst).expect("copy envelope");
        assert!(
            load_registry(&mut vault2).is_err(),
            "a foreign vault's registry must refuse to load"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&root2);
    }

    /// 2026-11-04: the summary the connector-status rider reads. Empty
    /// registry → count 0; only Connected entries are counted (the rider
    /// must never present a Waiting-for-login sign-in as usable).
    #[test]
    fn connected_registry_summary_counts_connected_only() {
        let root = std::env::temp_dir().join(format!(
            "unoone-webconn-summary-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("vault root");
        unoone_vault_core::Vault::create(&root, b"registry-check-987").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&root).expect("open");
        vault.unlock(b"registry-check-987").expect("unlock");

        // Fresh vault → empty registry.
        let (count, services) = connected_registry_summary(&mut vault).expect("fresh summary");
        assert_eq!((count, services), (0, Vec::<String>::new()));

        // Two connected + one still waiting for login → only 2 counted.
        let mut registry = load_registry(&mut vault).expect("registry");
        let mut connected = waiting_conn();
        connected.service = "gmail".to_owned();
        connected.status = ConnStatus::Connected;
        registry.connections.push(connected);
        let mut verified = waiting_conn();
        verified.service = "notion".to_owned();
        verified.status = ConnStatus::Connected;
        verified.evidence = EvidenceLevel::UserConfirmed;
        registry.connections.push(verified);
        registry.connections.push(waiting_conn());
        save_registry(&mut vault, &registry).expect("save");

        let (count, services) = connected_registry_summary(&mut vault).expect("summary");
        assert_eq!(count, 2, "only Connected connections count");
        assert!(
            services.contains(&"gmail".to_owned()) && services.contains(&"notion".to_owned()),
            "service names are listed: {services:?}"
        );
        assert!(
            !services.contains(&"whatsapp".to_owned()),
            "a non-connected entry must not be surfaced as usable: {services:?}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn registry_survives_registry_reopen_semantics_save_overwrites_the_same_record() {
        // save_registry uses one fixed record id: a second save must rewrite
        // the same envelope (no duplicate files pile up).
        let root = std::env::temp_dir().join(format!(
            "unoone-webconn-rewrite-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("vault root");
        unoone_vault_core::Vault::create(&root, b"registry-check-789").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&root).expect("open");
        vault.unlock(b"registry-check-789").expect("unlock");
        let mut registry = load_registry(&mut vault).expect("fresh");
        registry.connections.push(waiting_conn());
        save_registry(&mut vault, &registry).expect("save 1");
        let mut registry2 = load_registry(&mut vault).expect("reload");
        registry2.connections[0].status = ConnStatus::Connected;
        save_registry(&mut vault, &registry2).expect("save 2");
        let files = std::fs::read_dir(root.join("VAULT/records"))
            .expect("records dir")
            .count();
        assert_eq!(files, 1, "a second save must rewrite the same record id");
        let _ = std::fs::remove_dir_all(&root);
    }

    // -- passive watch + monitoring (2026-10-31 universal integration) ------

    #[test]
    fn connection_matches_host_covers_known_sites_raw_urls_and_subdomains() {
        let conn = waiting_conn();
        assert!(connection_matches_host(&conn, "web.whatsapp.com"));
        assert!(connection_matches_host(&conn, "www.web.whatsapp.com"));
        assert!(
            !connection_matches_host(&conn, "whatsapp.com"),
            "different host, not subdomain"
        );
        assert!(!connection_matches_host(
            &conn,
            "fakeweb.whatsapp.com.evil.example"
        ));

        // A raw-URL connection (unknown service) matches its own host.
        let mut raw = waiting_conn();
        raw.service = "my-tool".to_owned();
        raw.canonical_url = "https://app.acme-corp.example/inbox".to_owned();
        assert!(connection_matches_host(&raw, "app.acme-corp.example"));
        assert!(connection_matches_host(&raw, "v2.app.acme-corp.example"));
        assert!(
            !connection_matches_host(&raw, "acme-corp.example"),
            "bare apex is NOT covered by an app subdomain connection"
        );
        // An empty canonical URL can never match (honest guard).
        raw.canonical_url = String::new();
        assert!(!connection_matches_host(&raw, "anything.example"));
    }

    #[test]
    fn monitoring_toggle_persists_and_refuses_unknown_ids() {
        let root = std::env::temp_dir().join(format!(
            "unoone-webconn-monitor-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).expect("vault root");
        let _ = unoone_vault_core::Vault::create(&root, b"monitor-check-789");
        let mut vault = unoone_vault_core::Vault::open(&root).expect("open");
        vault.unlock(b"monitor-check-789").expect("unlock");
        let vault_arc = Arc::new(Mutex::new(Some(vault)));

        registry_setup_for_monitor(&vault_arc);
        let on = set_monitoring(&vault_arc, "c-1", true).expect("toggle on");
        assert_eq!(on.map(|c| c.monitoring_enabled), Some(true));
        let reloaded = with_conn_vault(&vault_arc, |v| load_registry(v)).expect("reload");
        assert!(
            reloaded.connections[0].monitoring_enabled,
            "toggle must persist"
        );
        let off = set_monitoring(&vault_arc, "c-1", false).expect("toggle off");
        assert_eq!(off.map(|c| c.monitoring_enabled), Some(false));
        assert!(
            set_monitoring(&vault_arc, "no-such-id", true)
                .expect("unknown id")
                .is_none(),
            "an unknown connection id must be refused as None, not invented"
        );

        // counts_only reports honestly for an unlocked vault.
        let report = counts_only(&vault_arc);
        assert!(report.vault_ok);
        assert_eq!(report.registered, 1);
        assert_eq!(report.connected, 1);
        // A vault holding no unlocked key carries vault_ok=false: consumers
        // must not read the counts then.
        let locked_arc = Arc::new(Mutex::new(Option::<unoone_vault_core::Vault>::None));
        let locked_report = counts_only(&locked_arc);
        assert!(!locked_report.vault_ok);
        assert_eq!(locked_report.registered, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    fn registry_setup_for_monitor(vault_arc: &Arc<Mutex<Option<Vault>>>) {
        with_conn_vault(vault_arc, |vault| {
            let mut registry = load_registry(vault)?;
            let mut conn = waiting_conn();
            conn.status = ConnStatus::Connected;
            registry.connections.push(conn);
            save_registry(vault, &registry)
        })
        .expect("seed registry");
    }

    #[test]
    fn watch_event_serializes_transition_fields_and_skips_none() {
        let event = WebConnEvent {
            connection_id: "c-9".to_owned(),
            service: "gmail".to_owned(),
            display_name: "Gmail".to_owned(),
            monitoring_enabled: true,
            from_status: ConnStatus::Connected,
            to_status: ConnStatus::ReconnectRequired,
            note: Some("the login screen appears to be up".to_owned()),
        };
        let json = serde_json::to_value(&event).expect("serialize");
        assert_eq!(json["from_status"], "connected");
        assert_eq!(json["to_status"], "reconnect_required");
        assert_eq!(json["monitoring_enabled"], true);
        // An empty report stays empty — no invented events.
        assert!(WebWatchReport::default().events.is_empty());
        assert!(!WebWatchReport::default().vault_ok);
    }
}
