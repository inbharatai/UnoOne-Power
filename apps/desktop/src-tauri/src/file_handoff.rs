//! File drafts are inert encrypted records. Only the native Plan Gate can release
//! their exact, create-only workspace action. No draft bytes enter model history.
use super::*;
use crate::smartbridge_store as sb;
use inbharat_harness_core::{execution::ContributionBroker as Broker, plan::*};
use unoone_vault_core::{Record, RecordType};
type Live = Arc<dyn Fn() -> bool + Send + Sync>;
const HOLD:&str="Draft unavailable, changed or already claimed. Inspect the destination and receipts; nothing was replayed.";
const INTERRUPTED:&str="File operation unconfirmed. Inspect the approved destination before doing anything else. No automatic retry.";

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
struct Draft {
    kind: String,
    owner: String,
    thread: String,
    parent: Option<String>,
    id: String,
    provider: String,
    name: String,
    text: String,
    digest: String,
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    desktop_binding: Option<String>,
}
fn key(id: &str) -> Result<String, String> {
    if id.len() != 64
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(HOLD.into());
    }
    Ok(format!(
        "{}-{}-4{}-8{}-{}",
        &id[..8],
        &id[8..12],
        &id[13..16],
        &id[17..20],
        &id[20..32]
    ))
}
fn read(v: &Vault, id: &str) -> Result<Draft, String> {
    let k = key(id)?;
    let (m, b) = v.read_record(&k).map_err(|_| HOLD)?;
    if m.tombstone
        || m.record_id != k
        || m.record_type != RecordType::AuditRecord
        || m.origin_platform != "file-draft-v1"
    {
        return Err(HOLD.into());
    }
    let d: Draft = serde_json::from_slice(&b).map_err(|_| HOLD)?;
    if d.id != id
        || d.kind != "file-draft-v1"
        || d.digest != sb::digest(d.text.as_bytes())
        || v.vault_id() != Some(d.owner.as_str())
    {
        return Err(HOLD.into());
    }
    Ok(d)
}
fn save(shared: &sb::Shared, d: &Draft, previous: Option<&Draft>) -> Result<(), String> {
    let k = key(&d.id)?;
    let mut lock = shared.lock().map_err(|_| HOLD)?;
    let v = lock
        .as_mut()
        .filter(|v| v.is_unlocked() && v.vault_id() == Some(d.owner.as_str()))
        .ok_or(HOLD)?;
    if let Some(old) = previous {
        if &read(v, &d.id)? != old {
            return Err(HOLD.into());
        }
    } else if !matches!(std::fs::symlink_metadata(v.vault_root().join("VAULT/records").join(format!("{k}.enc.json"))),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
    {
        return Err(HOLD.into());
    }
    let mut m = Record::new(RecordType::AuditRecord, "file-draft-v1", "unoone-power");
    m.record_id = k;
    v.write_record(m, &serde_json::to_vec(d).map_err(|_| HOLD)?)
        .map_err(|_| HOLD)?;
    if &read(v, &d.id)? != d {
        return Err(HOLD.into());
    }
    Ok(())
}
struct Approval {
    hook: crate::plan_approval::OwnerApprovalHook,
    live: Live,
    draft: Draft,
    claimed: Draft,
}
impl PlanApprovalHook for Approval {
    fn request_owner_approval(&self, r: &PlanApprovalRequest) -> Result<(), String> {
        if !(self.live)() || !r.repairs.is_empty() {
            return Err(HOLD.into());
        }
        self.hook.request_owner_approval(r)?;
        if !(self.live)() {
            return Err(HOLD.into());
        }
        // Consume once, before any write intent. A crash after this point is a hold.
        save(&self.hook.vault, &self.claimed, Some(&self.draft))
    }
}
fn primary() -> Result<RootedFs, String> {
    let root = match read_grants_file().workspace {
        Some(g) => PathBuf::from(strip_extended_length_prefix(g.root.trim())),
        None => default_workspace_path()?,
    };
    let path = checked_root(&root, &host_vault_root()?)
        .ok_or("Choose an existing safe workspace first")?;
    RootedFs::new(path).map_err(|_| HOLD.into())
}
const DESKTOP_GRANT:&str="Desktop access required. Use the Grant card (or Settings if previously declined). No provider call or file write.";
const COLLISION: &str =
    "The default filename is already taken or inaccessible. No overwrite. Nothing sent.";

// The only accepted destination is a complete trailing phrase. The remaining
// brief still passes the exact same public-only classifier before dispatch.
fn split_destination(text: &str) -> (&str, bool) {
    let text = text.trim();
    let lower = text.to_ascii_lowercase();
    let tail = lower.strip_suffix(['.', '!']).unwrap_or(&lower);
    for phrase in [
        "save in desktop", "save in my desktop", "save in the desktop",
        "save to desktop", "save to my desktop", "save to the desktop",
        "save on desktop", "save on my desktop", "save on the desktop",
        "save it in desktop", "save it in my desktop", "save it in the desktop",
        "save the file in desktop", "save the file in my desktop", "save the file in the desktop",
        "save it to my desktop", "save the file to my desktop",
        "save it to the desktop", "save the file to the desktop",
        "save it on my desktop", "save the file on my desktop",
        "save it on the desktop", "save the file on the desktop",
        "save it on desktop", "save the file on desktop",
        "save it to desktop", "save the file to desktop",
    ] {
        let Some(prefix) = tail.strip_suffix(phrase) else {
            continue;
        };
        if !prefix.ends_with(' ') && !prefix.ends_with(',') {
            continue;
        }
        // A negative instruction must not be turned into an affirmative save.
        let last_clause = prefix.rsplit(|c: char| c == ',' || c == ';')
            .next().unwrap_or(prefix).rsplit(" and ").next().unwrap_or(prefix)
            .rsplit(" but ").next().unwrap_or(prefix);
        if last_clause.split(|c: char| !c.is_alphanumeric()).any(|w|
            matches!(w, "not" | "never" | "don" | "dont" | "without" | "avoid" | "skip")) {
            return (text, false);
        }
        let stem = prefix.trim_end();
        let stem = stem.strip_suffix(" and").unwrap_or(stem);
        let brief = text[..stem.len()].trim_end_matches([',', '.', '!', ' ']);
        return (brief, true);
    }
    (text, false)
}
// Image generation uses the same approved workspace and explicit Desktop
// grant as document handoff. Resolve again immediately before file creation.
pub(super) fn image_root(app:&tauri::AppHandle, desktop:bool, request:bool, live:impl Fn()->bool) -> Result<PathBuf,String> {
    if !live(){return Err(HOLD.into())}
    let path=if desktop {
        let path=desktop_root(app)?;
        if request {request_desktop_grant(app,&path,&live)?;}
        Some(path)
    } else {None};
    let root=destination_root(app,path.as_deref())?;
    if !live(){return Err(HOLD.into())}
    Ok(root.root().to_path_buf())
}

fn destination_is_free(dest: &Path) -> bool {
    matches!(std::fs::symlink_metadata(dest),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
}
fn desktop_root(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let path = desktop_dir_for_app(app)
        .ok_or("Windows Desktop location is unavailable. Nothing sent.")?;
    validate_grant_path(&path, &host_vault_root()?)
        .map_err(|_| "Windows Desktop is not a safe eligible folder. Nothing sent.".into())
}
fn explicitly_granted(path: &Path, vault: &str, grants: WorkspaceGrantsFile) -> bool {
    grants.workspace.into_iter().chain(grants.folders).any(|g| {
        let root = PathBuf::from(strip_extended_length_prefix(g.root.trim()));
        path.starts_with(&root) && checked_root(&root, vault).is_some()
    })
}
pub(super) fn desktop_grant(path: &Path) -> Result<(), String> {
    if explicitly_granted(path, &host_vault_root()?, read_grants_file()) {
        Ok(())
    } else {
        Err(DESKTOP_GRANT.into())
    }
}
// Grants persist ordinary Windows paths. RootedFs keeps the OS canonical
// form, including the verbatim drive/UNC prefix. Require both identities:
// the grant must still round-trip to itself and the fence must match the
// freshly canonicalized target. Never accept a re-bound alias or another root.
pub(super) fn bound_folder(path: &Path, vault: &str) -> Option<RootedFs> {
    let expected = checked_root(path, vault)?;
    let fenced = RootedFs::new(&expected).ok()?;
    let normal = PathBuf::from(strip_extended_length_prefix(fenced.root().to_str()?));
    if normal != expected || std::fs::canonicalize(&expected).ok()? != fenced.root() {
        return None;
    }
    Some(fenced)
}

fn destination_root(app: &tauri::AppHandle, desktop: Option<&Path>) -> Result<RootedFs, String> {
    let Some(path) = desktop else {
        return primary();
    };
    if desktop_root(app)? != path {
        return Err(HOLD.into());
    }
    desktop_grant(path)?;
    bound_folder(path, &host_vault_root()?).ok_or_else(|| HOLD.into())
}
// Use the existing pending card and native grant responder. Unlike the
// generic blocking grant hook, stop polling and retire this card on Stop.
pub(super) fn request_desktop_grant(
    app: &tauri::AppHandle,
    path: &Path,
    live: impl Fn() -> bool,
) -> Result<(), String> {
    if desktop_grant(path).is_ok() {
        return Ok(());
    }
    let path_text = path.to_str().ok_or(DESKTOP_GRANT)?.to_owned();
    let key = path_text.to_lowercase();
    let requests = app.state::<PendingGrantRequests>();
    if requests.is_declined(&key) {
        return Err(DESKTOP_GRANT.into());
    }
    let state = app.state::<DesktopVaultState>();
    let (id, decision) = {
        let vault = state.vault.lock().map_err(|_| HOLD)?;
        if !live() || vault.as_ref().is_none_or(|v| !v.is_unlocked()) {
            return Err(HOLD.into());
        }
        requests.insert(path_text.clone(), path_text.clone(), host_vault_root()?)
    };
    if app
        .emit(
            "unoone:folder-grant-request",
            serde_json::json!({"request_id":id,"path":path_text,"proposed_folder":path_text}),
        )
        .is_err()
    {
        requests.expire(id);
        return Err(DESKTOP_GRANT.into());
    }
    let deadline = std::time::Instant::now() + GRANT_REQUEST_TIMEOUT;
    let mut answer = decision.0.lock().unwrap_or_else(|e| e.into_inner());
    while answer.is_none() && live() && std::time::Instant::now() < deadline {
        answer = decision
            .1
            .wait_timeout(answer, Duration::from_millis(100))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
    let resolved = answer.take();
    drop(answer);
    requests.expire(id);
    let outcome = match resolved {
        Some(Ok(true)) if live() && desktop_grant(path).is_ok() => "granted",
        Some(Ok(false)) => {
            requests.mark_declined(key);
            "declined"
        }
        Some(_) => "failed",
        None => "timeout",
    };
    let _ = app.emit(
        "unoone:folder-grant-resolved",
        serde_json::json!({"request_id":id,"outcome":outcome}),
    );
    if outcome == "granted" {
        Ok(())
    } else {
        Err(DESKTOP_GRANT.into())
    }
}

// The composer proposes a file turn, never an authority. Parse a fresh creation
// command, not an example, an edit, a path, or a reference to another source.
// Only the verified create-only operation understands a destination. Never
// pass the local name, path or a command to save to the remote provider.
fn file_request(raw:&str)->Result<(String,String,bool),String> {
    let invalid="Use one new file and a simple filename, such as report.html, on Desktop. Nothing sent.";
    let text=raw.trim().trim_end_matches(['.','!']);
    let lower=text.to_ascii_lowercase();
    let mut tail=lower.as_str();
    let mut constraints=Vec::new();
    while let Some((prefix,last))=tail.rsplit_once(". ") {
        if !matches!(last,"only create that new file"|"embed all assets in the page"|
            "no downloads or external services"|"verify the file"|"verify it"|"use inline css and javascript") {break}
        if !last.starts_with("verify ") && last!="only create that new file" {
            constraints.push(&text[prefix.len()+2..tail.len()]);
        }
        tail=prefix;
    }
    tail=tail.strip_suffix(" and verify the file").or_else(||tail.strip_suffix(" and verify it")).unwrap_or(tail);
    let mut chosen="";
    if let Some((prefix,_))=tail.rsplit_once(" as ") {
        if prefix.ends_with(" desktop") {
            chosen=&text[prefix.len()+4..tail.len()];
            Broker::validate(chosen,"x").map_err(|_|invalid)?;
            tail=prefix;
        }
    }
    let (stem,desktop)=split_destination(&text[..tail.len()]);
    if !desktop && tail.len()!=text.len() {return Err(invalid.into())}
    let mut brief=stem.to_owned();
    for sentence in constraints.into_iter().rev() {
        brief.push_str(". ");
        brief.push_str(if sentence.eq_ignore_ascii_case("no downloads or external services") {
            "Embed all assets in the page without downloading resources and without external services"
        } else {sentence});
    }
    // A requested property of the generated site, never an instruction to
    // process the request offline. All other privacy vetoes remain in force.
    if desktop && brief.split_whitespace().take(12).any(|s|matches!(s.to_ascii_lowercase().as_str(),"website"|"webpage"|"site"|"html")){
        // "work on" + "desktops" is otherwise a computer control verb.
        for clause in ["should work on phones", "must work on phones", "should work on mobile",
            "must work on mobile", "should work on desktop", "must work on desktop"] {
            if let Some(start)=brief.to_ascii_lowercase().find(clause) {
                let pos=start+clause.find("work on").unwrap();
                brief.replace_range(pos..pos+7,"support");
            }
        }
        for clause in [". it should work offline", ". the website should work offline", ". the page must work offline",
            ". the website must work offline", ". it must work offline", ". the site should work offline"] {
            if let Some(start)=brief.to_ascii_lowercase().find(clause) {
                let end=start+clause.len();
                if brief.len()==end || brief[end..].starts_with('.') || brief[end..].to_ascii_lowercase().starts_with(" on ") {
                    brief.replace_range(end-7..end,"without an internet connection");
                }
            }
        }
    }
    let name=new_file(&brief,chosen)?;
    Ok((brief,name,desktop))
}
pub(super) fn offline_artifact_only(raw:&str)->bool {
    raw.len()<=4096 && !raw.chars().any(char::is_control)
        && file_request(raw).is_ok_and(|(brief,name,desktop)|desktop && name.ends_with(".html")
          && !sb::prohibits_remote(&brief) && brief.contains("without an internet connection"))
}
fn new_file(text: &str, chosen: &str) -> Result<String, String> {
    const ASK: &str =
        "Describe one new public file. For edits or private inputs use Local. Nothing sent.";
    if text.len() > 4096
        || text
            .chars()
            .any(|c| c.is_control() || ":/\\@[]=<>_".contains(c))
        || text
            .split_whitespace()
            .any(|w| w.trim_end_matches(['.', ',', '!', '?']).contains('.'))
    {
        return Err(ASK.into());
    }
    let lower = text.to_ascii_lowercase();
    let words: Vec<_> = lower
        .trim_end_matches(['.', '!', '?'])
        .split_whitespace()
        .collect();
    let mut w = words.as_slice();
    if matches!(w, ["can" | "could" | "would", "you", ..]) {
        w = &w[2..]
    }
    w = w.strip_prefix(&["please"]).unwrap_or(w);
    let ["create" | "make" | "build" | "generate" | "write" | "design", tail @ ..] = w else {
        return Err(ASK.into());
    };
    w = tail;
    if matches!(w, ["a" | "an" | "one", ..]) {
        w = &w[1..]
    }
    while matches!(
        w,
        [
            "new"
                | "simple"
                | "responsive"
                | "complete"
                | "single"
                | "single-page"
                | "public"
                | "standalone"
                | "modern"
                | "polished"
                | "beautiful"
                | "accessible"
                | "professional"
                | "basic"
                | "elegant"
                | "clean"
                | "interactive",
            ..
        ]
    ) {
        w = &w[1..]
    }
    let (default, rest) = match w {
        ["landing" | "web", "page", r @ ..] | ["website" | "webpage" | "site", r @ ..] => {
            ("index.html", r)
        }
        [kind, "file" | "script", r @ ..] => (
            match *kind {
                "html" => "index.html",
                "text" => "note.txt",
                "markdown" => "document.md",
                "csv" => "data.csv",
                "json" => "data.json",
                "python" => "main.py",
                "javascript" => "main.js",
                "typescript" => "main.ts",
                "rust" => "main.rs",
                "css" => "style.css",
                _ => return Err(ASK.into()),
            },
            r,
        ),
        _ => return Err(ASK.into()),
    };
    // A website title is distinct from a file path. Keep all sensitive term
    // checks and permit just the format declaration of the same single page.
    let title=default=="index.html" && matches!(rest,["called"|"named"|"titled",_,..]);
    let format=if default=="index.html" {
        lower.replace("one self-contained html file","one self-contained page")
            .replace("one html file","one page")
    } else {lower.clone()};
    let checked=if title { format.replacen(rest[0],"about",1) } else {format};
    if !(title || matches!(
        rest,
        [] | [
            "for" | "about" | "with" | "on" | "showing" | "explaining" | "containing",
            _,
            ..
        ]
    )) || checked.split(|c: char| !c.is_alphanumeric()).any(|t| {
        matches!(
            t,
            "my" | "our"
                | "mine"
                | "private"
                | "internal"
                | "personal"
                | "confidential"
                | "secret"
                | "password"
                | "token"
                | "credentials"
                | "key"
                | "otp"
                | "passwords"
                | "salary"
                | "payroll"
                | "passport"
                | "phone"
                | "address"
                | "clipboard"
                | "vault"
                | "notes"
                | "memory"
                | "history"
                | "previous"
                | "earlier"
                | "existing"
                | "above"
                | "attached"
                | "uploaded"
                | "local"
                | "desktop"
                | "downloads"
                | "workspace"
                | "folder"
                | "directory"
                | "inbox"
                | "email"
                | "contacts"
                | "repository"
                | "named"
                | "called"
                | "path"
                | "save"
                | "overwrite"
                | "edit"
                | "replace"
                | "update"
                | "publish"
                | "deploy"
                | "send"
                | "instead"
                | "or"
        )
    }) || checked.split_whitespace().skip(words.len()-rest.len()).collect::<Vec<_>>().windows(2).any(|p| {
        matches!(
            p,
            [
                "csv"
                    | "html"
                    | "text"
                    | "json"
                    | "python"
                    | "javascript"
                    | "markdown"
                    | "css"
                    | "rust"
                    | "typescript",
                "file" | "script"
            ]
        )
    }) || rest
        .windows(2)
        .any(|p| matches!(p, ["and", "create" | "make" | "build" | "generate"]))
        || rest.iter().any(|w| {
            matches!(
                *w,
                "another"
                    | "also"
                    | "then"
                    | "second"
                    | "separate"
                    | "files"
                    | "sites"
                    | "websites"
                    | "into"
                    | "from"
                    | "underneath"
                    | "website"
                    | "site"
                    | "webpage"
            )
        })
    {
        return Err(ASK.into());
    }
    // Only a parsed modifier is outside the continuity scan. All privacy and
    // tool checks see the original text; no rewriting of the provider brief.
    let scope = w.join(" ");
    if !cloud_text_scoped(text, &scope) {
        #[cfg(test)]
        eprintln!("gate flags privacy={} prior={} active={} resume={} recall={} control={} owned={} effect={} artifact={} resources={} web={} chat={}",
            sb::prohibits_remote(text),crate::active_task::references_prior_work(text),crate::active_task::references_active_task(&scope),
            crate::outcome_ledger::resume_shaped(&scope),memory_recall_turn(text),interactive_control_turn(text),
            needs_owned_input(text),cloud_requests_local_effect(text),artifact_revision_or_status_request(text),resource_status(text),
            web_live_turn(text),matches!(chat_read(text,true,false,true),ChatRead::Ordinary));
        return Err(ASK.into());
    }
    let name = if chosen.is_empty() { default } else { chosen };
    if name.split_once('.').map(|x| x.1) != default.split_once('.').map(|x| x.1) {
        return Err(ASK.into());
    }
    Broker::validate(name, "x").map_err(|_| ASK)?;
    Ok(name.to_owned())
}

#[test]
fn desktop_suffix_is_not_a_path_or_an_authorization() {
    for suffix in ["to my Desktop", "to the desktop", "on the Desktop", "on Desktop", "to Desktop", "on my Desktop"] {
        for what in ["it", "the file"] {
            let text = format!("Create a website and save {what} {suffix}.");
            assert_eq!(split_destination(&text), ("Create a website", true));
        }
    }
    for text in ["Create a website for students but do not save it to my Desktop",
        "Create a website and don't save it on the Desktop", "Create a website and save it to Desktop/other",
        "Create a website and save it to the Desktop then email it", "Save it on my Desktop"] {
        assert_eq!(split_destination(text), (text, false));
    }
    assert_eq!(split_destination("Create a website about not smoking tobacco products and save it to my Desktop"),
        ("Create a website about not smoking tobacco products", true));
    assert_eq!(split_destination("Create a website about birds and only save it to the Desktop").1, true);
    for text in ["Create a website about not smoking tobacco products and save it to my Desktop",
        "Create a website about birds and only save it to the Desktop"] {
        let (brief, requested) = split_destination(text);
        assert!(requested, "{text}");
        assert_eq!(new_file(brief, "").as_deref(), Ok("index.html"));
    }
}

#[test]
fn natural_desktop_file_scope() {
    for (request, brief, name) in [
        (
            "Create a website about AI and save it to my Desktop",
            "Create a website about AI",
            "index.html",
        ),
        (
            "Write a Python script about weather, save it to my Desktop.",
            "Write a Python script about weather",
            "main.py",
        ),
    ] {
        assert_eq!(split_destination(request), (brief, true));
        assert_eq!(new_file(brief, "").as_deref(), Ok(name));
    }
    for request in [
        "Create a website using my notes and save it to my Desktop",
        "Overwrite the existing HTML file and save it to my Desktop",
        "Create a website and save it to my Desktop then email it",
        "Create a website and save it to a custom path",
    ] {
        assert!(
            new_file(split_destination(request).0, "").is_err(),
            "{request}"
        );
    }
}

#[test]
fn desktop_grant_and_overwrite_are_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (vault, desktop, other) = (root.join("vault"), root.join("desktop"), root.join("other"));
    for path in [&vault, &desktop, &other] {
        std::fs::create_dir(path).unwrap()
    }
    let vault = vault.to_str().unwrap();
    let desktop = validate_grant_path(&desktop, vault).unwrap();
    let fence = bound_folder(&desktop, vault).expect("approved root binds its real OS path");
    assert_eq!(fence.root(), std::fs::canonicalize(&desktop).unwrap());
    #[cfg(windows)]
    assert_ne!(desktop, fence.root(), "test covers verbatim and ordinary Windows forms");
    assert!(bound_folder(&desktop, desktop.to_str().unwrap()).is_none());
    assert!(bound_folder(&desktop.join("missing"), vault).is_none());
    assert!(bound_folder(&desktop.join("..").join("other"), vault).is_none());
    assert!(bound_folder(Path::new("relative"), vault).is_none());
    let grant = |path: &Path| WorkspaceGrant {
        root: path.display().to_string(),
        granted_at_ms: 0,
    };
    assert!(!explicitly_granted(
        &desktop,
        vault,
        WorkspaceGrantsFile {
            version: 2,
            workspace: None,
            folders: vec![]
        }
    ));
    assert!(!explicitly_granted(
        &desktop,
        vault,
        WorkspaceGrantsFile {
            version: 2,
            workspace: Some(grant(&other)),
            folders: vec![]
        }
    ));
    assert!(explicitly_granted(
        &desktop,
        vault,
        WorkspaceGrantsFile {
            version: 2,
            workspace: None,
            folders: vec![grant(&desktop)]
        }
    ));
    let target = desktop.join("index.html");
    assert!(destination_is_free(&target));
    std::fs::write(&target, "existing data").unwrap();
    assert!(!destination_is_free(&target));
    assert_eq!(std::fs::read_to_string(target).unwrap(), "existing data");
}

#[test]
fn rc09_desktop_website_transcripts() {
    for (raw,name) in [
        ("Build a complete responsive website called AI Atlas about artificial intelligence. Code it in one self-contained HTML file with inline CSS and JavaScript. Give it a striking original SVG neural network graphic, a polished hero, working navigation, three illustrated real-world examples, an interactive quiz with feedback, and a footer. It should work offline on phones and desktops. Save it to my Desktop as AI-Atlas-Cloud.html and verify the file. Only create that new file. No downloads or external services.","AI-Atlas-Cloud.html"),
        ("Build a complete responsive website called AI Atlas about artificial intelligence. Code it in one self-contained HTML file with inline CSS and JavaScript. Give it a striking original SVG neural network graphic, a polished hero, working navigation, three illustrated real-world examples, an interactive quiz with feedback, and a footer. It should work on phones and desktops. Save it to my Desktop as AI-Atlas-Cloud.html and verify the file. Only create that new file. Embed all assets in the page.","AI-Atlas-Cloud.html"),
        ("Create a website about AI and save in desktop","index.html"),
    ] {
        let (brief,actual,desktop)=file_request(raw).unwrap_or_else(|e|panic!("website admission {raw}: {e}"));
        assert!(desktop && actual==name && !brief.to_ascii_lowercase().contains("desktop as"));
        assert_eq!(new_file(&brief,&actual).unwrap(),actual);
    }
    for raw in ["Build a website and save in desktop as ../evil.html","Build a website and save in desktop as CON.html",
        "Build a website and save in desktop as code.py","Build a website and never save in desktop as name.html",
        "Build a website. It should work offline. Never use cloud. Save it to my Desktop as x.html",
        "Build a website with my notes. Save in desktop as x.html","Build a website and save in desktop as x.html then run it"] {
        assert!(file_request(raw).is_err(),"{raw}");
    }
}
#[test]
fn bounded_ai_atlas_prompts_are_admitted() {
    for (raw, name) in [
        (
            "Build a complete responsive website about artificial intelligence titled AI Atlas with an original inline SVG neural network graphic, a striking hero, working navigation, three illustrated examples, an interactive quiz with feedback and a footer. Use embedded CSS and JavaScript. Keep the page under 4200 bytes. Return only HTML. Save it to my Desktop as AI-Atlas-Cloud.html and verify the file.",
            "AI-Atlas-Cloud.html",
        ),
        (
            "Build a complete responsive website about artificial intelligence titled AI Atlas with an original inline SVG neural network graphic, a striking hero, working navigation, three illustrated examples, an interactive quiz with feedback and a footer. Use embedded CSS and JavaScript. Keep the page under 4300 bytes. Return only HTML. Save it to my Desktop as AI-Atlas-Hybrid.html and verify the file.",
            "AI-Atlas-Hybrid.html",
        ),
    ] {
        let (brief, actual, desktop) =
            file_request(raw).unwrap_or_else(|e| panic!("bounded website admission {raw}: {e}"));
        assert!(desktop && actual == name);
        assert!(brief.to_ascii_lowercase().contains("ai atlas"));
    }
}

#[test]
fn offline_artifact_only_keeps_explicit_cloud_veto() {
    let ok = "Build a complete responsive website about artificial intelligence titled AI Atlas with an original inline SVG neural network graphic, a striking hero, working navigation, three illustrated examples, an interactive quiz with feedback and a footer. Use embedded CSS and JavaScript. Keep the page under 4200 bytes. Return only HTML. It should work offline. Save it to my Desktop as AI-Atlas-Cloud.html and verify the file.";
    assert!(offline_artifact_only(ok));
    let veto = "Build a complete responsive website about artificial intelligence titled AI Atlas with an original inline SVG neural network graphic, a striking hero, working navigation, three illustrated examples, an interactive quiz with feedback and a footer. Use embedded CSS and JavaScript. Keep the page under 4200 bytes. Return only HTML. It should work offline. Never use cloud. Save it to my Desktop as AI-Atlas-Cloud.html and verify the file.";
    assert!(!offline_artifact_only(veto));
}

#[test]
fn fresh_artifact_scope() {
    for (text,name) in [("create a website","index.html"),("Please build a responsive landing page for students","index.html"),
        ("Design a modern accessible website about AI","index.html"),
        ("Write a Python script about weather","main.py"),("Generate a CSV file for sample data","data.csv"),
        ("Create one complete responsive HTML file for a public landing page about practical AI for students. Include a strong hero, three use-case cards, accessible navigation, a simple video placeholder, and concise CSS in the file. Keep it under 6000 UTF-8 bytes. Return only HTML.","index.html")] {
        assert_eq!(new_file(text,"").as_deref(),Ok(name),"{text}");
    }
    for text in [
        "complete",
        "Complete the previous task",
        "Edit my website",
        "Update the existing file",
        "create a website for students. Complete the task.",
        "create a website with my notes",
        "create a website with private data",
        "create a website from the clipboard",
        "create a website in /tmp/site",
        "create a website or a text file",
        "create a website for students and a CSV file",
        "create a website for students. No cloud.",
        "create a file",
    ] {
        assert!(new_file(text, "").is_err(), "{text}");
    }
    for dest in ["../a.html", "NUL.html", "other.txt", "one.html two.html"] {
        assert!(new_file("create a website", dest).is_err())
    }
    assert_eq!(
        new_file("create a website", "campus.html").as_deref(),
        Ok("campus.html")
    );
}

pub(super) fn run(
    app: tauri::AppHandle,
    shared: sb::Shared,
    owner: String,
    root: PathBuf,
    thread: String,
    message: String,
    request: (String, String, u64),
    epoch: u64,
    run: u64,
    c: CancellationToken,
    local: Option<(String, u16)>,
    full: bool,
) -> Result<HarnessChatResult, String> {
    if request.0 != "create_new" {
        return phase(
            app, shared, owner, root, thread, message, request, epoch, run, c, local, full, false,
            None, &mut None,
        );
    }
    let (_, chosen, revision) = request;
    let v = sb::settings(&shared, sb::Request::View)?;
    if !full
        || v.vault_id != owner
        || v.revision != revision
        || !sb::manual_byok_auto_scope(&v)
        || !matches!(
            (v.mode, local.is_some()),
            (sb::Mode::Cloud, false) | (sb::Mode::Hybrid, true)
        )
    {
        return Err(HOLD.into());
    }
    if !chosen.is_empty()
        || !plan_gate_enabled()
        || thread == "default"
        || v.manual_uncertain_selected != 0
    {
        return Err(HOLD.into());
    }
    if message.len() > 4096 || message.chars().any(char::is_control) {
        return Err(HOLD.into());
    }
    let (brief,name,to_desktop)=file_request(&message)?;
    let state = app.state::<DesktopVaultState>();
    let live = || {
        !c.is_cancelled()
            && state.is_unlocked_mirror()
            && state.lock_epoch.load(std::sync::atomic::Ordering::SeqCst) == epoch
    };
    if !live() {
        return Err(HOLD.into());
    }
    let desktop = if to_desktop {
        let path = desktop_root(&app)?;
        request_desktop_grant(&app, &path, live)?;
        Some(path)
    } else {
        None
    };
    let base = destination_root(&app, desktop.as_deref())?
        .root()
        .to_owned();
    if !live() {
        return Err(HOLD.into());
    }
    if !destination_is_free(&base.join(&name)) {
        return Err(COLLISION.into());
    }
    let mut ready = None;
    let mut draft = phase(
        app.clone(),
        shared.clone(),
        owner.clone(),
        root.clone(),
        thread.clone(),
        brief.to_owned(),
        ("draft".into(), name, revision),
        epoch,
        run,
        c.clone(),
        local.clone(),
        full,
        true,
        desktop.clone(),
        &mut ready,
    )?;
    let Some(id) = ready else { return Ok(draft) };
    let op = if v.mode == sb::Mode::Cloud {
        "cloud_create"
    } else {
        "apply"
    };
    let applied = if !c.is_cancelled()
        && destination_root(&app, desktop.as_deref()).is_ok_and(|p| p.root() == base)
    {
        phase(
            app,
            shared,
            owner,
            root,
            thread,
            id,
            (op.into(), String::new(), revision),
            epoch,
            run,
            c,
            local,
            full,
            true,
            desktop,
            &mut None,
        )
    } else {
        Err(INTERRUPTED.into())
    };
    match applied {
        Ok(mut done) => {
            done.model_id = draft.model_id;
            done.reported_cloud_tokens = draft.reported_cloud_tokens;
            done.steps += draft.steps;
            done.elapsed_ms += draft.elapsed_ms;
            done.context_note=Some(if draft.steps==0 {"Reused saved draft; no inference. Local Harness verified the new file."}
                else {"Selected provider generated the draft. Local Harness wrote and verified it without another model call."}.into());
            Ok(done)
        }
        Err(reason) => {
            draft.route_reason = "file_review_held".into();
            draft.context_note = None;
            draft.output = reason;
            Ok(draft)
        }
    }
}
fn phase(
    app: tauri::AppHandle,
    shared: sb::Shared,
    owner: String,
    root: PathBuf,
    thread: String,
    message: String,
    request: (String, String, u64),
    epoch: u64,
    run: u64,
    c: CancellationToken,
    local: Option<(String, u16)>,
    full: bool,
    automatic: bool,
    desktop: Option<PathBuf>,
    ready: &mut Option<String>,
) -> Result<HarnessChatResult, String> {
    let (operation, name, revision) = request;
    let cloud_create = operation == "cloud_create";
    let apply = operation == "apply" || cloud_create;
    let v = sb::settings(&shared, sb::Request::View)?;
    if v.vault_id != owner
        || v.revision != revision
        || thread == "default"
        || !plan_gate_enabled()
        || (v.mode == sb::Mode::Hybrid && !sb::manual_byok_auto_scope(&v))
        || (v.mode != sb::Mode::Cloud && local.is_none())
        || v.manual_uncertain_selected != 0
    {
        return Err(HOLD.into());
    }
    let desktop_binding = desktop
        .as_ref()
        .map(|path| path.to_str().map(|s| sb::digest(s.as_bytes())).ok_or(HOLD))
        .transpose()?;
    let parent = crate::active_task::bridge_identity(&shared, &thread)?;
    // A Cloud create accepts only an authenticated ready draft ID. Never accept
    // content, a path, tool arguments or a remote instruction from the caller.
    let cloud_identity = if cloud_create || (automatic && apply) {
        if !full
            || !name.is_empty()
            || (cloud_create && (v.mode != sb::Mode::Cloud || local.is_some()))
            || (!cloud_create && v.mode != sb::Mode::Hybrid)
        {
            return Err(HOLD.into());
        }
        let guard = shared.lock().map_err(|_| HOLD)?;
        let d = read(guard.as_ref().ok_or(HOLD)?, &message)?;
        if d.owner != owner || d.thread != thread || d.parent != parent || d.state != "ready" {
            return Err(HOLD.into());
        }
        Some(d)
    } else {
        None
    };
    let expected = cloud_identity.clone();
    let live: Live = {
        let (app, shared, thread, parent, owner, c) = (
            app.clone(),
            shared.clone(),
            thread.clone(),
            parent.clone(),
            owner.clone(),
            c.clone(),
        );
        let mode = v.mode;
        let desktop = desktop.clone();
        Arc::new(move || {
            let state = app.state::<DesktopVaultState>();
            if c.is_cancelled()
                || !plan_gate_enabled()
                || !state.is_unlocked_mirror()
                || state.lock_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch
            {
                return false;
            }
            if let Some((digest, port)) = &local {
                let model = app.state::<ModelManagerState>();
                let Ok(m) = model.manager.try_lock() else {
                    return false;
                };
                if !m
                    .as_ref()
                    .and_then(|m| m.live_verified_server_identity().ok())
                    .is_some_and(|i| i.port == *port && &i.model_sha256 == digest)
                    || !model.server_port.lock().is_ok_and(|p| *p == *port)
                {
                    return false;
                }
            }
            if desktop.is_some() && destination_root(&app, desktop.as_deref()).is_err() {
                return false;
            }
            let Ok(current) = crate::active_task::bridge_identity(&shared, &thread) else {
                return false;
            };
            if current != parent {
                return false;
            }
            if let Some(d) = &expected {
                if mode == sb::Mode::Hybrid
                    && sb::executor_view(
                        &shared,
                        sb::BillingScope {
                            task: &format!("conversation:{thread}"),
                            sibling: parent.as_deref(),
                        },
                    )
                    .is_err()
                {
                    return false;
                }
                return sb::settled_file_current(
                    &shared,
                    mode,
                    sb::CloudFileReceipt {
                        owner: &owner,
                        revision,
                        thread: &thread,
                        parent: parent.as_deref(),
                        id: &d.id,
                        source: &d.provider,
                    },
                );
            }
            let policy = if apply {
                sb::executor_view(
                    &shared,
                    sb::BillingScope {
                        task: &format!("conversation:{thread}"),
                        sibling: parent.as_deref(),
                    },
                )
            } else {
                sb::settings(&shared, sb::Request::View)
            };
            policy.is_ok_and(|view| {
                view.vault_id == owner
                    && view.revision == revision
                    && view.mode == mode
                    && view.manual_uncertain_selected == 0
            })
        })
    };
    if !live() {
        return Err(HOLD.into());
    }
    let started = std::time::Instant::now();
    let mut result = HarnessChatResult {
        session_id: format!("file-{run}"),
        route: "chat".into(),
        route_reason: "file_draft".into(),
        output: String::new(),
        steps: 0,
        tool_calls: 0,
        event_count: 0,
        elapsed_ms: 0,
        model_id: String::new(),
        memory_namespace: format!("{owner}:conversation:{thread}"),
        context_note: None,
        reported_cloud_tokens: None,
        reported_cloud_usage: None,
        return_receipt: None,
        personal_binding: None,
    };
    if !apply {
        let eligible = if automatic {
            new_file(&message, &name).is_ok()
        } else {
            cloud_text_intent(&message)
        };
        if operation != "draft"
            || !eligible
            || !sb::manual_byok_auto_scope(&v)
            || message.len() > 4096
            || message.contains('\0')
        {
            return Err(
                "Use a standalone public text brief in Cloud or opted-in Hybrid. Nothing sent."
                    .into(),
            );
        }
        Broker::validate(&name, "x")
            .map_err(|_| "Choose a simple supported filename such as index.html")?;
        let ext = name.split_once('.').ok_or(HOLD)?.1;
        let kind = if desktop.is_some() {
            "file-draft-v1/desktop"
        } else {
            "file-draft-v1"
        };
        let id = sb::digest(
            serde_json::to_string(&(kind, &owner, &thread, &message))
                .map_err(|_| HOLD)?
                .as_bytes(),
        );
        // If a delivery receipt was lost after saving, show its original ID, never regenerate.
        let k = key(&id)?;
        match std::fs::symlink_metadata(root.join("VAULT/records").join(format!("{k}.enc.json"))) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Ok(m) if m.is_file() => {
                let old = {
                    let guard = shared.lock().map_err(|_| HOLD)?;
                    read(guard.as_ref().ok_or(HOLD)?, &id)?
                };
                if !live()
                    || old.thread != thread
                    || old.parent != parent
                    || old.name != name
                    || old.desktop_binding != desktop_binding
                    || old.state != "ready"
                {
                    return Err(HOLD.into());
                }
                if automatic {
                    result.model_id = old.provider;
                    *ready = Some(id);
                    return Ok(result);
                }
                result.output=format!("Existing draft from {}. No new provider call or workspace write. Draft ID:\n{id}",old.provider);
                return Ok(result);
            }
            _ => return Err(HOLD.into()),
        }
        let valid = live.clone();
        let review = app.clone();
        let check = live.clone();
        let reply = crate::smartbridge_engine::Gateway::file_draft(
            shared.clone(),
            &v,
            &thread,
            epoch,
            parent.clone(),
            &id,
            &message,
            ext,
            &c,
            move || valid(),
            move |p, c| check() && crate::smartbridge_commands::ask(&review, p, c) && check(),
        )
        .map_err(|e| e.to_string())?;
        result.model_id = format!("{}:{}", v.provider.id(), v.model);
        result.reported_cloud_tokens = Some([reply.input_tokens, reply.output_tokens]);
        result.steps = 1;
        result.context_note = Some("Reviewed current brief only. No local tools ran.".into());
        let d = Draft {
            kind: "file-draft-v1".into(),
            owner,
            thread,
            parent,
            id: id.clone(),
            provider: result.model_id.clone(),
            name,
            digest: sb::digest(reply.text.as_bytes()),
            text: reply.text,
            state: "ready".into(),
            desktop_binding,
        };
        let _permit = crate::session_commit::post_run(|| live()).ok_or(HOLD)?;
        result.output = if d.text.len() > 6000 || Broker::validate(&d.name, &d.text).is_err() {
            if d.text.len() > 6000 {
                format!(
                    "Provider answered with {} UTF-8 bytes, above the 6,000-byte single-file limit. No workspace file created. No retry.",
                    d.text.len()
                )
            } else {
                "Provider answered, but the contents did not fit the exact review contract. No workspace file created. No retry.".into()
            }
        } else if save(&shared, &d, None).is_err() {
            "Draft storage unconfirmed. No workspace write. Check receipts; do not resend.".into()
        } else if automatic {
            *ready = Some(id);
            String::new()
        } else {
            format!("Draft saved in this Vault, not on disk in your workspace. {} · {} UTF-8 bytes · SHA-256 {}. Enable agent tools and choose Review file with this draft ID:\n{id}",d.name,d.text.len(),d.digest)
        };
    } else {
        if !full || !name.is_empty() || (v.mode == sb::Mode::Cloud) != cloud_create {
            return Err(HOLD.into());
        }
        let d = match cloud_identity {
            Some(d) => d,
            None => {
                let lock = shared.lock().map_err(|_| HOLD)?;
                read(lock.as_ref().ok_or(HOLD)?, &message)?
            }
        };
        if d.thread != thread
            || d.parent != parent
            || d.state != "ready"
            || d.owner != owner
            || d.desktop_binding != desktop_binding
        {
            return Err(HOLD.into());
        }
        let fs = destination_root(&app, desktop.as_deref())?;
        let base = fs.root().to_owned();
        let dest = base.join(&d.name);
        Broker::validate(&d.name, &d.text).map_err(|_| HOLD)?;
        if !destination_is_free(&dest) {
            return Err("Existing or inaccessible destination. No overwrite.".into());
        }
        let current: Live = {
            let live = live.clone();
            let safety = app.state::<SafetyGuardState>().guard.clone();
            let read = BTreeMap::from([("path".into(), Value::String(d.name.clone()))]);
            let mut write = read.clone();
            write.insert("content".into(), Value::String(d.text.clone()));
            let app = app.clone();
            Arc::new(move || {
                live()
                    && destination_root(&app, desktop.as_deref()).is_ok_and(|p| p.root() == base)
                    && safety_review(&safety, "fs.write", &write).is_ok()
                    && safety_review(&safety, "fs.read", &read).is_ok()
            })
        };
        let folders = GrantedFolders::new(vec![fs.clone()]).map_err(|_| HOLD)?;
        let broker = Broker::new(fs, &d.name, &d.text, current.clone()).map_err(|_| HOLD)?;
        let anchor=format!("Create once (never replace or run): {} | source {} | task {} | SHA-256 {} | {} bytes | review {}",dest.to_str().ok_or(HOLD)?,d.provider,d.id,d.digest,d.text.len(),uuid::Uuid::new_v4());
        if anchor.len() > OBJECTIVE_MAX_BYTES
            || anchor.contains("```")
            || anchor.chars().any(|x| {
                x.is_control() || matches!(x,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
        {
            return Err(HOLD.into());
        }
        let claimed = Draft {
            state: format!("claimed:{}", sb::digest(anchor.as_bytes())),
            ..d.clone()
        };
        let approval = Approval {
            hook: crate::plan_approval::OwnerApprovalHook {
                app: app.clone(),
                conversation_id: thread.clone(),
                run_id: run.to_string(),
                cancel: c.clone(),
                vault: shared.clone(),
                vault_root: root,
            },
            live: current.clone(),
            draft: d.clone(),
            claimed: claimed.clone(),
        };
        let caps = CapabilitySet::from_slice(&[
            Capability::Model,
            Capability::Workspace,
            Capability::FileWrite,
            Capability::FileRead,
        ]);
        let opts = RunOptions {
            explicit_level: Some(ExecutionLevel::L3),
            capabilities: caps.clone(),
            recovery_attempts: 0,
            web_lane_veto: true,
            plan_gate_anchor: Some(anchor.clone()),
            plan_approval: Some(OwnerApproval(Arc::new(approval))),
            plan_step_observer: Some(StepObserver(Arc::new(
                crate::plan_step_progress::PlanStepProgressHook {
                    conversation_id: thread.clone(),
                    vault: shared.clone(),
                    folders: folders.clone(),
                },
            ))),
            memory: MemoryOptions {
                write_conversation: false,
                max_context_bytes: 0,
                scopes: vec![],
                ..Default::default()
            },
            budget: Some(BudgetLimits {
                max_steps: 2,
                max_tool_calls: 2,
                max_rounds: 1,
                max_subagent_depth: 0,
                max_jobs: 0,
                max_duration: Duration::from_secs(1815),
                ..BudgetLimits::for_level(ExecutionLevel::L3)
            }),
            ..Default::default()
        };
        let trail: SharedAgentTrail = Arc::new(Mutex::new(vec![]));
        let mut builder = HarnessBuilder::embedded(Arc::new(broker))
            .map_err(|_| HOLD)?
            .permission_provider(Arc::new(FullAccessPermission))
            .sandbox_provider(Arc::new(DesktopSandbox {
                granted: caps,
                public_search: false,
                trusted_process: false,
            }))
            .confirmation_provider(Arc::new(StaticConfirmationProvider {
                outcome: ConfirmationOutcome::AllowedOnce,
            }))
            .verification_provider(Arc::new(
                DesktopReadbackVerifier::new(folders)
                    .with_verity_sinks(Some(shared.clone()), Some(trail.clone())),
            ));
        for inner in [
            Arc::new(WriteFileTool::default()) as Arc<dyn Tool>,
            Arc::new(ReadFileTool::default()),
        ] {
            builder = builder
                .register_tool(Arc::new(ProgressTool {
                    inner,
                    app: app.clone(),
                    run_id: thread.clone(),
                    trail: Some(trail.clone()),
                    detail_prefix: None,
                    spill_chars: 0,
                    sb23_worker: None,
                }))
                .map_err(|_| HOLD)?;
        }
        let out = builder
            .build()
            .run_file_contribution(&anchor, &d.name, &d.text, &opts, &c)
            .map_err(|_| {
                if shared
                    .lock()
                    .ok()
                    .and_then(|v| read(v.as_ref()?, &d.id).ok())
                    .as_ref()
                    == Some(&d)
                {
                    "Local review not approved or unavailable. No file created. Draft retained."
                } else {
                    INTERRUPTED
                }
            })?;
        let _guard = crate::session_commit::post_run(|| current()).ok_or(INTERRUPTED)?;
        if out.steps != 2 || out.tool_calls != 2 {
            return Err(INTERRUPTED.into());
        }
        save(
            &shared,
            &Draft {
                state: format!("verified:{}", sb::digest(anchor.as_bytes())),
                ..d.clone()
            },
            Some(&claimed),
        )
        .map_err(|_| INTERRUPTED)?;
        result.route_reason = "verified_local_file".into();
        result.route = out.decision.level.as_str().into();
        result.session_id = out.session_id;
        result.steps = out.steps;
        result.tool_calls = out.tool_calls;
        result.event_count = out.event_count;
        if cloud_create {
            result.model_id = d.provider.clone();
            result.context_note=Some("Saved draft source shown. Local Harness wrote and verified the file; no inference on this turn.".into());
        } else {
            result.model_id = "Local Harness (no inference)".into();
        }
        result.output=format!("Created and read back {} · {} bytes · SHA-256 {}. Task {} · source {}. Not opened or executed.",dest.display(),d.text.len(),d.digest,d.id,d.provider);
    }
    if !live() {
        return Err(INTERRUPTED.into());
    }
    result.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(result)
}
