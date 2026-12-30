//! Bounded local lookup and atomic record projections. No script execution,
//! model-authored tool arguments, durable embeddings or cross-Vault caches.
use super::*;
use inbharat_harness_core::routing::ExecutionLevel;
use inbharat_harness_core::{
    CancellationToken, Capability, CapabilitySet, HarnessBuilder, MemoryOptions, RunOptions,
    RunOutcome, Session,
};
use std::sync::Mutex;
type Rows = Vec<(String, String, String)>;
#[derive(PartialEq, Eq)]
struct Snapshot {
    owner: String,
    root: std::path::PathBuf,
    items: Vec<(String, String, String, String)>,
}
fn safe_title(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 96
        && t.trim() == t
        && t.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}
fn catalog(v: &Vault) -> Result<Snapshot, String> {
    if !v.is_unlocked() {
        return Err("Unlock the Vault first.".into());
    }
    let root = v.vault_root().to_owned();
    let owner = v.vault_id().ok_or("Missing Vault identity")?.to_string();
    let mut items = Vec::new();
    for s in load_prompt_skill_candidates(&root, v).0 {
        if s.workspace == WORKSPACE_PERSONAL
            && s.status == STATUS_VERIFIED
            && validate_learning_skill(&s).is_ok()
            && safe_title(&s.title)
            && s.steps.len() <= MAX_PROMPT_SKILL_BYTES
        {
            items.push((s.title, s.steps, s.skill_id, s.updated_at));
        }
    }
    items.sort();
    if items.is_empty() {
        return Err("No eligible personal procedures. Check the Vault, review a draft and verify its steps first.".into());
    }
    Ok(Snapshot { owner, root, items })
}
pub(crate) fn reserved(raw: &str) -> bool {
    let mut words = raw.trim_start().split_whitespace();
    let verb = words.next().unwrap_or("");
    let noun = words
        .next()
        .unwrap_or("")
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap_or("");
    ((verb.eq_ignore_ascii_case("run") || verb.eq_ignore_ascii_case("export"))
        && noun.eq_ignore_ascii_case("skills"))
        || ((verb.eq_ignore_ascii_case("find") || verb.eq_ignore_ascii_case("export"))
            && noun.eq_ignore_ascii_case("skill"))
}
pub(crate) fn command(raw: &str) -> bool {
    raw.trim().split_once(':').is_some_and(|(a, _)| {
        a.eq_ignore_ascii_case("run skills")
            || a.eq_ignore_ascii_case("find skill")
            || a.eq_ignore_ascii_case("export skills")
    })
}
fn compose(s: &Snapshot, body: &str) -> Result<Rows, String> {
    let (asked, wire) = body
        .split_once('|')
        .ok_or("Use Run skills: First title + Second title | field=value; other=value")?;
    let fields=scalar_record(wire).ok_or("Use one complete record. Duplicate keys, missing values or unsupported formats cannot be used.")?;
    let mut rows = vec![];
    let mut seen = std::collections::BTreeSet::new();
    for t in asked.split('+').map(str::trim) {
        if !safe_title(t) || rows.len() >= 4 || !seen.insert(t.to_lowercase()) {
            return Err("Choose one to four distinct, exact verified titles.".into());
        }
        let mut candidates = s
            .items
            .iter()
            .filter(|x| x.0.to_lowercase() == t.to_lowercase());
        let skill = candidates.next().ok_or(
            "A requested procedure is unavailable or unverified. No partial results were returned.",
        )?;
        if candidates.next().is_some() {
            return Err(
                "More than one verified procedure has this title. Retire the obsolete one first."
                    .into(),
            );
        }
        let q = format!("Use the {}: {}", skill.0, wire.trim());
        let (key,value)=projection(&skill.0,&skill.1,&q).ok_or("A field, condition or supported copy rule was missing. Check the record and retry; no partial results were returned.")?;
        if fields.get(&key).copied() != Some(value) {
            return Err("Record binding changed.".into());
        }
        rows.push((skill.0.clone(), key, value.to_owned()));
    }
    Ok(rows)
}
fn suggest(s: &Snapshot, query: &str, port: Option<u16>) -> Result<(Rows, &'static str), String> {
    let query = query.trim();
    if query.is_empty() || query.len() > 256 || query.chars().any(char::is_control) {
        return Err("Use Find skill: followed by a short description.".into());
    }
    let mut names: Vec<_> = s.items.iter().map(|x| x.0.clone()).collect();
    names.sort_by_key(|n| n.to_lowercase());
    if names.len() > 256 {
        return Err("Too many eligible procedures. Use the Skills library search.".into());
    }
    let mut unique: Vec<_> = names
        .iter()
        .filter(|n| {
            names
                .iter()
                .filter(|v| v.to_lowercase() == n.to_lowercase())
                .take(2)
                .count()
                == 1
        })
        .cloned()
        .collect();
    unique.sort_by_key(|t| {
        std::cmp::Reverse(
            usize::from(t.to_lowercase() == query.to_lowercase()) * 100
                + skill_terms(t)
                    .iter()
                    .filter(|w| skill_terms(query).contains(w))
                    .count(),
        )
    });
    let mut mode = "Local title search";
    let mut ranks = Vec::new();
    if !unique.is_empty() && unique.len() <= 24 {
        if let Some(port) = port {
            let mut input = vec![crate::embed_client::embed_query_text(query)];
            input.extend(
                unique
                    .iter()
                    .map(|t| crate::embed_client::embed_turn_text(t, "")),
            );
            if let Ok(vecs) = crate::embed_client::EmbedClient::new(port)
                .embed_with_timeout(&input, std::time::Duration::from_millis(3500))
            {
                if vecs.len() == input.len()
                    && vecs.iter().all(|v| {
                        v.len() == 768
                            && v.iter().all(|x| x.is_finite())
                            && v.iter().any(|x| *x != 0.0)
                    })
                {
                    mode = "Local EmbeddingGemma title suggestions";
                    for (v, t) in vecs.iter().skip(1).zip(&unique) {
                        let score = crate::semantic_memory::cosine(&vecs[0], v);
                        if score.is_finite() && score >= 0.35 {
                            ranks.push((score, t.clone()))
                        }
                    }
                }
            }
        }
    }
    for title in &unique {
        let score = if title.to_lowercase() == query.to_lowercase() {
            Some(2.0)
        } else {
            skill_match_score(title, query)
        };
        if let Some(score) = score {
            ranks.push((score, title.clone()))
        }
    }
    ranks.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut seen = std::collections::BTreeSet::new();
    let out: Rows = ranks
        .into_iter()
        .filter(|(_, t)| seen.insert(t.clone()))
        .take(3)
        .map(|(_, t)| (t, String::new(), String::new()))
        .collect();
    if out.is_empty() {
        return Err("No clear match. Try the exact title in Skills.".into());
    }
    Ok((out, mode))
}
pub(crate) fn run(
    shared: &Mutex<Option<Vault>>,
    raw: &str,
    owner: &str,
    cancel: &CancellationToken,
    port: impl FnOnce() -> Option<u16>,
    current: impl Fn() -> bool,
) -> Result<(RunOutcome, &'static str), String> {
    let check = || {
        if !current() || cancel.is_cancelled() {
            Err("Stopped or session changed. No result released.".to_string())
        } else {
            Ok(())
        }
    };
    let snapshot = || -> Result<Snapshot, String> {
        check()?;
        let g = shared.lock().map_err(|_| "Vault busy")?;
        let s = catalog(g.as_ref().ok_or("Unlock the Vault first.")?)?;
        if s.owner != owner {
            return Err("Vault changed.".into());
        }
        Ok(s)
    };
    if !command(raw) || export_command(raw) || raw.len() > 2048 {
        return Err("Invalid local skill request.".into());
    }
    let first = snapshot()?;
    check()?;
    let (op, data) = raw.trim().split_once(':').ok_or("Missing procedure")?;
    let (rows, mode) = if op.eq_ignore_ascii_case("find skill") {
        suggest(&first, data, port())?
    } else {
        (
            compose(&first, data)?,
            "Verified local record fields; no model or tools",
        )
    };
    check()?;
    let options = RunOptions {
        provider: "local-skill".into(),
        model: "local-skill".into(),
        explicit_level: Some(ExecutionLevel::L0),
        tools_veto: true,
        web_lane_veto: true,
        capabilities: CapabilitySet::from_slice(&[Capability::Model]),
        memory: MemoryOptions {
            max_context_bytes: 0,
            write_conversation: false,
            scopes: vec![],
            ..Default::default()
        },
        ..Default::default()
    };
    let harness = HarnessBuilder::local_embedded(&first.root)
        .map_err(|_| "Cannot initialize private skill reader")?
        .build();
    let mut session = Session::in_memory().map_err(|_| "Cannot start private session")?;
    let out = harness
        .run_skill_readback(&mut session, raw, &rows, &options, cancel)
        .map_err(|_| "The local skill readback was not verified.")?;
    if out.tool_calls != 0 || snapshot()? != first {
        return Err(
            "The skill catalog or session changed. Review the current version and retry.".into(),
        );
    }
    check()?;
    Ok((out, mode))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_compose_revoke_and_stale() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("skills");
        let pin = b"disposable-only-09";
        Vault::create(&root, pin).unwrap();
        let mut v = Vault::open(&root).unwrap();
        v.unlock(pin).unwrap();
        let owner = v.vault_id().unwrap().to_owned();
        let mut ids = vec![];
        for (n, step) in [
            ("Travel reference", "Return the value of field route."),
            (
                "Booking number",
                "Return field code when state equals active.",
            ),
            ("Never approved", "Return the value of field route."),
        ] {
            let x = learning_skill_new(n, step, None, "personal").unwrap();
            save_learning_skill_to_vault(&mut v, &root, &x).unwrap();
            if n != "Never approved" {
                verify_learning_skill_from_vault(&mut v, &root, &x.skill_id).unwrap();
            }
            ids.push(x.skill_id)
        }
        drop(v);
        let mut v = Vault::open(&root).unwrap();
        v.unlock(pin).unwrap();
        let shared = Mutex::new(Some(v));
        let c = CancellationToken::new();
        let q =
            "Run skills: Travel reference + Booking number | code=003; route=West; state=active";
        let call = |raw: &str| run(&shared, raw, &owner, &c, || None, || true).map(|x| x.0.output);
        assert_eq!(
            call(q).unwrap(),
            "Travel reference: West\nBooking number: 003"
        );
        assert!(call(&q.replace("active", "held")).is_err());
        assert!(call(&q.replace("route=West", "route=A; route=B")).is_err());
        assert!(call(&q.replace("Booking number", "Never approved")).is_err());
        assert!(call(&q.replace("Booking number", "Travel reference")).is_err());
        assert!(call("Find skill: Travel reference")
            .unwrap()
            .contains("Travel reference"));
        assert!(run(&shared, q, "other", &c, || None, || true).is_err());
        assert!(run(&shared, q, &owner, &c, || None, || false).is_err());
        assert!(run(
            &shared,
            "Find skill: Travel reference",
            &owner,
            &c,
            || {
                let mut guard = shared.lock().unwrap();
                remove_learning_skill_from_vault(guard.as_mut().unwrap(), &root, &ids[0]).unwrap();
                None
            },
            || true
        )
        .is_err());
        assert!(call(q).is_err());
        c.cancel(inbharat_harness_core::CancelCause::User);
        assert!(call("Find skill: Booking number").is_err());
    }
}
#[cfg(test)]
#[test]
fn stamp_tracks_winner_and_corrupt_competitor_cannot_disappear() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("skill-store");
    let pass = b"synthetic-review-09";
    Vault::create(&root, pass).unwrap();
    let mut v = Vault::open(&root).unwrap();
    v.unlock(pass).unwrap();
    let chosen = learning_skill_new(
        "Transit band",
        "Return the value of field route.",
        None,
        "personal",
    )
    .unwrap();
    save_learning_skill_to_vault(&mut v, &root, &chosen).unwrap();
    verify_learning_skill_from_vault(&mut v, &root, &chosen.skill_id).unwrap();
    let pin = |vault: &Vault| {
        pinned_rider(
            &root,
            vault,
            "Find the transit band: route=K3; code=A2",
            "personal",
            &[],
        )
    };
    let before = pin(&v).unwrap();
    let other = learning_skill_new("Unrelated note", "Review draft.", None, "personal").unwrap();
    save_learning_skill_to_vault(&mut v, &root, &other).unwrap();
    assert_eq!(pin(&v).unwrap(), before);
    remove_learning_skill_from_vault(&mut v, &root, &chosen.skill_id).unwrap();
    assert!(pin(&v).is_none());
    let revised = learning_skill_new(
        "Transit band",
        "Return the value of field route.",
        None,
        "personal",
    )
    .unwrap();
    save_learning_skill_to_vault(&mut v, &root, &revised).unwrap();
    verify_learning_skill_from_vault(&mut v, &root, &revised.skill_id).unwrap();
    assert_ne!(before.1, pin(&v).unwrap().1);
    std::fs::write(root.join("VAULT/records/missing.enc.json"), b"broken").unwrap();
    assert!(pin(&v).is_none());
}

pub(crate) fn export_command(raw: &str) -> bool {
    raw.trim()
        .split_once(':')
        .is_some_and(|(v, _)| v.eq_ignore_ascii_case("export skills"))
}

// Only the typed command chooses the sources and destination. A procedure
// can select one named count, never a tool, path, payload or query.
#[derive(PartialEq, Eq)]
pub(crate) struct Export {
    snapshot: Snapshot,
    titles: String,
    pub(crate) sources: Vec<(&'static str, &'static str)>,
    pub(crate) path: String,
}
type Sources = Vec<(&'static str, &'static str)>;
fn export_parts(raw: &str) -> Option<(&str, Sources, &str)> {
    if !export_command(raw) || raw.len() > 512 || raw.chars().any(char::is_control) {
        return None;
    }
    let (titles, tail) = raw.trim().split_once(':')?.1.split_once('|')?;
    let (names, path) = tail.split_once(" -> ")?;
    let stem = path.strip_suffix(".txt")?;
    if stem.is_empty()
        || stem.len() > 64
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    let mut sources = vec![];
    for name in names.split('+').map(str::trim) {
        let source = match name {
            "labels" => ("labels", "mail.labels"),
            "calendars" => ("calendars", "calendar.list"),
            "events" => ("events", "calendar.events"),
            _ => return None,
        };
        if sources.contains(&source) {
            return None;
        }
        sources.push(source);
    }

    let mut seen = std::collections::BTreeSet::new();
    for title in titles.split('+').map(str::trim) {
        if !title.is_ascii() || !safe_title(title) || !seen.insert(title.to_ascii_lowercase()) {
            return None;
        }
    }
    if seen.len() != sources.len() {
        return None;
    }
    inbharat_harness_core::runtime::resolve_user_text_write(&format!("Write probe to {path}"))?;
    Some((titles, sources, path))
}
// Reconcile a historical receipt with the command's ordered sources without
// reactivating, looking up, or retaining the old procedures.
pub(super) fn export_input(raw: &str, tools: &[String]) -> Option<String> {
    let (titles, sources, path) = export_parts(raw)?;
    if !tools
        .iter()
        .map(String::as_str)
        .eq(sources.iter().map(|s| s.1).chain(["fs.write", "fs.read"]))
    {
        return None;
    }
    let names = titles
        .split('+')
        .map(|t| t.trim().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("+");
    Some(format!("{names}|{}", path.to_ascii_lowercase()))
}
impl Export {
    pub(crate) fn root(&self) -> &std::path::Path {
        &self.snapshot.root
    }
    fn parse(snapshot: Snapshot, raw: &str) -> Option<Self> {
        let (titles, sources, path) = export_parts(raw)?;
        let plan = Self {
            snapshot,
            titles: titles.trim().into(),
            sources,
            path: path.into(),
        };
        // Validate the complete composition and target before any connector read.
        plan.literal(&vec![0; plan.sources.len()])?;
        Some(plan)
    }
    pub(crate) fn literal(&self, counts: &[usize]) -> Option<String> {
        if counts.len() != self.sources.len() {
            return None;
        }
        let wire = self
            .sources
            .iter()
            .zip(counts)
            .map(|((key, _), n)| format!("{key}={n}"))
            .collect::<Vec<_>>()
            .join("; ");
        let rows = compose(&self.snapshot, &format!("{} | {wire}", self.titles)).ok()?;
        if rows.len() != counts.len() {
            return None;
        }
        let mut fields = vec![];
        for ((title, key, value), (expected, _)) in rows.into_iter().zip(&self.sources) {
            if key != *expected || !title.is_ascii() {
                return None;
            }
            // No conditionals, example-based rules or fallback keys at a data boundary.
            let rule = &self.snapshot.items.iter().find(|x| x.0 == title)?.1;
            if rule.trim_end_matches('.') != format!("Return the value of field {key}") {
                return None;
            }
            fields.push(format!("{title} ({key}): {value}"));
        }
        let content = fields.join("; ");
        let raw = format!("Write \"{content}\" to {}", self.path);
        let action = inbharat_harness_core::runtime::resolve_user_text_write(&raw)?;
        (action.arguments.get("path")?.as_str() == Some(self.path.as_str())
            && action.arguments.get("content")?.as_str() == Some(content.as_str()))
        .then_some(raw)
    }
}
pub(crate) fn export_plan(v: &Vault, owner: &str, raw: &str) -> Option<Export> {
    let s = catalog(v).ok()?;
    if s.owner != owner {
        return None;
    }
    Export::parse(s, raw)
}

#[test]
fn export_binds_title_source_order_and_literal_destination() {
    let parse = |raw: &str| {
        Export::parse(
            Snapshot {
                owner: "a".into(),
                root: ".".into(),
                items: vec![
                    (
                        "Mailbox".into(),
                        "Return the value of field labels.".into(),
                        "id".into(),
                        "rev".into(),
                    ),
                    (
                        "Week".into(),
                        "Return the value of field events.".into(),
                        "id2".into(),
                        "rev".into(),
                    ),
                ],
            },
            raw,
        )
    };
    let raw = "Export skills: Mailbox + Week | labels + events -> report.txt";
    assert!(reserved(raw) && command(raw));
    let p = parse(raw).unwrap();
    assert_eq!(
        p.literal(&[5, 2]).unwrap(),
        "Write \"Mailbox (labels): 5; Week (events): 2\" to report.txt"
    );
    assert!(p.literal(&[5]).is_none());
    for bad in [
        "../report.txt",
        "CON.txt",
        "file.md",
        "file.txt -> other.txt",
        ".txt",
    ] {
        assert!(parse(&raw.replace("report.txt", bad)).is_none())
    }
    for bad in [
        "events + labels",
        "labels + labels",
        "mail.search",
        "labels",
        "labels + events + calendars",
    ] {
        assert!(parse(&raw.replace("labels + events", bad)).is_none())
    }
}
