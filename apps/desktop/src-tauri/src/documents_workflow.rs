//! Host-only section receipts. No model-provided counter, workspace sidecar,
//! excerpt, or suffix comparison can establish progress.
use crate::{documents::verified_document_snapshot, granted_fs::GrantedFolders};
use inbharat_harness_core::RootedFs;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};
use unoone_vault_core::{Record, RecordType, Vault};

const HOLD:&str="Document checkpoint unavailable or inconsistent. Inspect the original artifact before continuing; no completion verified.";
const ORDER:&str="Use consecutive headings ## Section 1: Title, ## Section 2: Title, etc., each followed by distinct nonempty prose. Never replay a section.";
const MAX: usize = 512;
const LIMIT: usize = 512 * 1024;
fn hash(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn tokens(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Clone)]
pub(crate) struct Job<'a> {
    owner: String,
    root: PathBuf,
    current: Arc<dyn Fn() -> bool + Send + Sync + 'a>,
    vault: Arc<Mutex<Option<Vault>>>,
    binding: String,
    numbered: bool,
    titles: Vec<String>,
    phrases: Vec<String>,
}
#[derive(Serialize, Deserialize, PartialEq, Debug)]
#[serde(deny_unknown_fields)]
struct Section {
    id: usize,
    exact: String,
    prose: String,
    words: usize,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Step {
    request: String,
    end: usize,
    artifact: String,
    extracted: String,
    sections: Vec<Section>,
    // Only authenticated vault records retain source for binary re-rendering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binary_source: Option<(String, String)>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ledger {
    binding: String,
    destination: String,
    kind: String,
    steps: Vec<Step>,
    pending: bool,
}
#[derive(Debug)]
pub(crate) struct Progress {
    pub words: usize,
    pub sections: usize,
    pub digest: String,
    pub reference_markers: u16,
    pub matched_phrases: u16,
}

#[derive(Default)]
struct Evidence {
    links: std::collections::HashSet<String>,
    matched: usize,
}

// Match ordered literal phrases on token boundaries, never using title text.
// A partial prefix is diagnostic only and never proves semantic completeness.
fn phrase_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(['.', ',', ';', ':', '!', '?', '"', '(', ')'])
                .to_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

// The numbered grammar is deliberately narrow. Only the host-assigned next
// ordinal is accepted; heading text and Markdown decoration earn no words.
fn sections(
    text: &str,
    first: usize,
    numbered: bool,
    job: &Job,
    evidence: &mut Evidence,
) -> Result<Vec<Section>, String> {
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        let heading = trimmed.trim_start_matches('#').trim_start();
        let lower = heading.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("section ")
            .filter(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        {
            let digits = rest
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .unwrap_or_default();
            let tail = &rest[digits.len()..];
            if digits != (first + starts.len()).to_string()
                || !tail.is_empty() && !tail.starts_with([':', '.', ' ', '-'])
            {
                return Err(ORDER.into());
            }
            if let Some(expected) = job.titles.get(first + starts.len() - 1) {
                let title = tokens(tail.trim_start_matches([':', '.', ' ', '-']));
                if title.to_lowercase() != expected.to_lowercase() {
                    return Err(format!("Wrong title for section {}. Use the corresponding user-specified title in order.", first + starts.len()));
                }
            }
            starts.push((offset, offset + line.len()));
        } else if numbered
            && !trimmed.is_empty()
            && (trimmed.starts_with('#') || starts.is_empty())
            && !(first == 1 && offset == 0 && trimmed.starts_with("# "))
        {
            return Err(ORDER.into());
        }
        offset += line.len();
    }
    if starts.is_empty() {
        if numbered {
            return Err(ORDER.into());
        }
        starts.push((0, 0));
    }
    let mut result = Vec::new();
    for (i, &(start, body)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(text.len(), |s| s.0);
        let prose = tokens(&text[body..end]);
        if evidence.matched < job.phrases.len() {
            let words = phrase_tokens(&prose);
            let mut rest = words.as_slice();
            while let Some(phrase) = job.phrases.get(evidence.matched) {
                let needle = phrase_tokens(phrase);
                if needle.is_empty() {
                    break;
                }
                let Some(pos) = rest
                    .windows(needle.len())
                    .position(|w| w == needle.as_slice())
                else {
                    break;
                };
                rest = &rest[pos + needle.len()..];
                evidence.matched += 1;
            }
        }
        // Literal markers only: never fetch links, or treat them as proof of support.
        for raw in prose.split_whitespace() {
            let url = raw
                .rsplit_once("](")
                .map_or(raw, |(_, u)| u)
                .trim_matches(['<', '>', '(', ')', '.', ',', ';']);
            if let Some(rest) = url
                .strip_prefix("https://")
                .or_else(|| url.strip_prefix("http://"))
            {
                let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
                if host.contains('.')
                    && !host.contains('@')
                    && !host.starts_with('.')
                    && !host.ends_with('.')
                {
                    evidence.links.insert(hash(
                        rest.split('#')
                            .next()
                            .unwrap_or_default()
                            .trim_end_matches('/'),
                    ));
                }
            }
        }
        let words = prose
            .split_whitespace()
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .count();
        if words == 0 {
            return Err(ORDER.into());
        }
        result.push(Section {
            id: first + i,
            exact: hash(&text[start..end]),
            prose: hash(prose.to_lowercase()),
            words,
        });
    }
    Ok(result)
}
impl Ledger {
    fn progress(&self) -> Result<Progress, String> {
        let mut seen = std::collections::HashSet::new();
        let mut words = 0usize;
        if self.steps.len() > MAX {
            return Err(HOLD.into());
        }
        for step in &self.steps {
            if step.sections.is_empty() {
                return Err(HOLD.into());
            }
            for s in &step.sections {
                if s.id != seen.len() + 1
                    || seen.len() >= MAX
                    || s.words == 0
                    || !seen.insert(&s.prose)
                {
                    return Err(ORDER.into());
                }
                words = words.checked_add(s.words).ok_or(HOLD)?;
            }
        }
        Ok(Progress {
            words,
            sections: seen.len(),
            reference_markers: 0,
            matched_phrases: 0,
            digest: self.steps.last().ok_or(HOLD)?.artifact.clone(),
        })
    }
    fn binary_body(&self) -> Result<String, String> {
        let mut body = String::new();
        for step in &self.steps {
            let (_, chunk) = step.binary_source.as_ref().ok_or(HOLD)?;
            body.push_str(chunk);
        }
        Ok(body)
    }
    fn verify(&self, bytes: &[u8], job: &Job) -> Result<Progress, String> {
        let mut p = self.progress()?;
        let last = self.steps.last().ok_or(HOLD)?;
        if last.end != bytes.len() || hash(bytes) != last.artifact {
            return Err(HOLD.into());
        }
        let text = verified_document_snapshot(&self.kind, bytes)?;
        if hash(&text) != last.extracted {
            return Err(HOLD.into());
        }
        let binary = matches!(self.kind.as_str(), "pdf" | "docx");
        if binary {
            let (title, _) = self.steps[0].binary_source.as_ref().ok_or(HOLD)?;
            if !crate::doc_writer::ordered_binary_text(
                &self.kind,
                title,
                &self.binary_body()?,
                &text,
            ) {
                return Err("Binary readback: ordered text mismatch".into());
            }
        }
        let mut evidence = Evidence::default();
        let mut start = 0;
        for step in &self.steps {
            let chunk = if binary {
                step.binary_source.as_ref().ok_or(HOLD)?.1.as_str()
            } else {
                text.get(start..step.end).ok_or(HOLD)?
            };
            if step.sections
                != sections(
                    chunk,
                    step.sections[0].id,
                    !job.titles.is_empty(),
                    job,
                    &mut evidence,
                )?
            {
                return Err(HOLD.into());
            }
            start = step.end;
        }
        p.matched_phrases = u16::try_from(evidence.matched).map_err(|_| HOLD)?;
        p.reference_markers = u16::try_from(evidence.links.len()).map_err(|_| HOLD)?;
        Ok(p)
    }
}
struct Target {
    fence: RootedFs,
    rel: PathBuf,
    destination: String,
    kind: String,
}
impl Target {
    fn new(folders: &GrantedFolders, name: &str) -> Result<Self, String> {
        let (fence, rel) = folders
            .document_route(Path::new(name))
            .map_err(|e| e.to_string())?;
        if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(HOLD.into());
        }
        let destination = hash(fence.root().join(&rel).to_str().ok_or(HOLD)?);
        let kind = rel
            .extension()
            .and_then(|e| e.to_str())
            .ok_or(HOLD)?
            .to_ascii_lowercase();
        if !matches!(kind.as_str(), "md" | "txt" | "docx" | "pdf") {
            return Err(HOLD.into());
        }
        Ok(Self {
            fence,
            rel,
            destination,
            kind,
        })
    }
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        // Do not interpret generic fence/open failures as empty files.
        let mut current = self.fence.root().to_path_buf();
        for part in self.rel.components() {
            current.push(part);
            match current.symlink_metadata() {
                Ok(m) if m.is_symlink() => return Err(HOLD.into()),
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(HOLD.into()),
            }
        }
        self.fence
            .read_bytes(&self.rel)
            .map(Some)
            .map_err(|e| e.to_string())
    }
}
impl<'a> Job<'a> {
    #[cfg(test)]
    pub(crate) fn new(
        vault: Arc<Mutex<Option<Vault>>>,
        conversation: &str,
        job_id: &str,
        numbered: bool,
    ) -> Self {
        let guard = vault.lock().unwrap();
        let open = guard.as_ref().unwrap();
        Self::bound(
            vault.clone(),
            conversation,
            job_id,
            numbered,
            open.vault_id().unwrap(),
            open.vault_root(),
            || true,
        )
    }

    // Identity comes from dispatch, never from a later occupant of the slot.
    // Epoch is a live authorization check, not part of the durable restart key.
    pub(crate) fn bound(
        vault: Arc<Mutex<Option<Vault>>>,
        conversation: &str,
        job_id: &str,
        numbered: bool,
        owner: &str,
        root: &Path,
        current: impl Fn() -> bool + Send + Sync + 'a,
    ) -> Self {
        let binding = hash(format!(
            "w09:{}:{conversation}:{job_id}",
            conversation.len()
        ));
        Self {
            vault,
            owner: owner.to_owned(),
            root: root.to_owned(),
            current: Arc::new(current),
            binding,
            numbered,
            titles: vec![],
            phrases: vec![],
        }
    }
    pub(crate) fn with_requirements(
        mut self,
        state: &crate::active_task::DocumentJobState,
    ) -> Self {
        self.titles = state.ordered_titles.clone();
        self.phrases = state.ordered_phrases.clone();
        self.numbered |=
            !self.titles.is_empty() || !self.phrases.is_empty() || state.reference_floor > 0;
        self
    }
    fn authorize(&self, vault: &Vault) -> Result<(), String> {
        if self.owner.is_empty()
            || self.root.as_os_str().is_empty()
            || !vault.is_unlocked()
            || vault.vault_id() != Some(self.owner.as_str())
            || vault.vault_root() != self.root.as_path()
            || !(self.current)()
        {
            return Err(HOLD.into());
        }
        Ok(())
    }
    fn transaction<T>(
        &self,
        target: &Target,
        op: impl FnOnce(&mut Ledger, &mut dyn FnMut(&Ledger) -> Result<(), String>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut guard = self.vault.lock().map_err(|_| HOLD)?;
        let vault = guard.as_mut().ok_or(HOLD)?;
        self.transaction_locked(vault, target, |state, vault, id| {
            op(state, &mut |l| {
                let data = serde_json::to_vec(l).map_err(|_| HOLD)?;
                if data.len() > LIMIT {
                    return Err(HOLD.into());
                }
                let mut record = Record::new(RecordType::ContextSnapshot, "DESKTOP", "local");
                record.record_id = id.to_owned();
                self.authorize(vault)?;
                vault.write_record(record, &data).map_err(|_| HOLD)?;
                let (saved, actual) = vault.read_record(id).map_err(|_| HOLD)?;
                if saved.tombstone || actual != data {
                    return Err(HOLD.into());
                }
                Ok(())
            })
        })
    }

    // Hold the document checkpoint lock through active-task compare and save.
    // Caller already holds the same vault mutex and the active ledger lock.
    pub(crate) fn review_locked<T>(
        &self,
        vault: &mut Vault,
        folders: &GrantedFolders,
        name: &str,
        accept: impl FnOnce(&mut Vault, Progress, String, String) -> Result<T, String>,
    ) -> Result<T, String> {
        let t = Target::new(folders, name)?;
        self.transaction_locked(vault, &t, |ledger, vault, _| {
            if ledger.pending {
                return Err(HOLD.into());
            }
            let bytes = t.read()?.ok_or(HOLD)?;
            let p = ledger.verify(&bytes, self)?;
            let text = verified_document_snapshot(&ledger.kind, &bytes)?;
            if text.len() > 2 * 1024 * 1024 || t.read()?.as_deref() != Some(bytes.as_slice()) {
                return Err(HOLD.into());
            }
            self.authorize(vault)?;
            let path = t.fence.root().join(&t.rel);
            accept(vault, p, text, path.to_str().ok_or(HOLD)?.to_owned())
        })
    }

    fn transaction_locked<T>(
        &self,
        vault: &mut Vault,
        target: &Target,
        op: impl FnOnce(&mut Ledger, &mut Vault, &str) -> Result<T, String>,
    ) -> Result<T, String> {
        self.authorize(vault)?;
        let key = hash(format!("{}:{}", self.owner, self.binding));
        let id = format!(
            "{}-{}-4{}-8{}-{}",
            &key[..8],
            &key[8..12],
            &key[13..16],
            &key[17..20],
            &key[20..32]
        );
        let root = vault.vault_root().join("VAULT");
        let dir = root.join("locks");
        let lock = dir.join("documents-w07.lock");
        if !dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            || lock.symlink_metadata().is_ok_and(|m| !m.is_file())
        {
            return Err(HOLD.into());
        }
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock)
            .map_err(|_| HOLD)?;
        file.try_lock().map_err(|_| HOLD)?;
        self.authorize(vault)?;
        let path = root.join("records").join(format!("{id}.enc.json"));
        let mut state: Ledger = match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger {
                binding: key.clone(),
                destination: target.destination.clone(),
                kind: target.kind.clone(),
                steps: vec![],
                pending: false,
            },
            Ok(m) if m.is_file() && m.len() <= (4 * LIMIT) as u64 => {
                let (record, data) = vault.read_record(&id).map_err(|_| HOLD)?;
                if record.tombstone || data.len() > LIMIT {
                    return Err(HOLD.into());
                }
                let l: Ledger = serde_json::from_slice(&data).map_err(|_| HOLD)?;
                if l.binding != key || l.destination != target.destination || l.kind != target.kind
                {
                    return Err(HOLD.into());
                }
                l.progress()?;
                l
            }
            _ => return Err(HOLD.into()),
        };
        self.authorize(vault)?;
        let result = op(&mut state, vault, &id)?;
        self.authorize(vault)?;
        Ok(result)
    }
    fn request(title: &str, content: &str, append: bool) -> String {
        hash(format!("{append}:{}:{title}:{content}", title.len()))
    }
    pub(crate) fn inspect(
        &self,
        folders: &GrantedFolders,
        name: &str,
        call: Option<(&str, &str, bool)>,
    ) -> Result<Progress, String> {
        let t = Target::new(folders, name)?;
        self.transaction(&t, |l, _| {
            if l.pending
                || call.is_some_and(|(title, text, a)| {
                    !l.steps
                        .last()
                        .is_some_and(|s| s.request == Self::request(title, text, a))
                })
            {
                return Err(HOLD.into());
            }
            l.verify(&t.read()?.ok_or(HOLD)?, self)
        })
    }
    pub(crate) fn write(
        &self,
        folders: &GrantedFolders,
        name: &str,
        title: &str,
        content: &str,
        append: bool,
        mut check: impl FnMut() -> Result<(), String>,
    ) -> Result<Progress, String> {
        let t = Target::new(folders, name)?;
        let request = Self::request(title, content, append);
        let binary = matches!(t.kind.as_str(), "docx" | "pdf");
        if content.trim().is_empty() || content.len() > 16384 || title.len() > 2048 {
            return Err(HOLD.into());
        }
        const RETRY: &str =
            "Interrupted write: reconcile by resubmitting only the identical pending call.";
        const START: &str =
            "Use a new filename. Resume only by appending to the unchanged verified document.";
        self.transaction(&t, |l, save| {
            // Verification (especially PDF extraction) and cancellation checks can
            // take time. Never close a pending receipt over an intervening edit.
            let finish =
                |l: &mut Ledger,
                 bytes: &[u8],
                 check: &mut dyn FnMut() -> Result<(), String>,
                 save: &mut dyn FnMut(&Ledger) -> Result<(), String>| {
                    let p = l.verify(bytes, self)?;
                    check()?;
                    if t.read()?.as_deref() != Some(bytes) {
                        return Err(HOLD.to_owned());
                    }
                    l.pending = false;
                    save(l)?;
                    Ok(p)
                };
            let before = t.read()?;
            if l.pending {
                let last = l.steps.last().ok_or(HOLD)?;
                if last.request != request {
                    return Err(RETRY.into());
                }
                if let Some(bytes) = before.as_ref().filter(|b| hash(b) == last.artifact) {
                    return finish(l, bytes, &mut check, save);
                }
                l.steps.pop(); // disk must still prove the exact prior state below
            }
            let first = match (&before, append, l.steps.is_empty()) {
                (None, false, true) => 1,
                (Some(bytes), true, false) => l.verify(bytes, self)?.sections + 1,
                _ => return Err(START.into()),
            };
            let mut chunk = String::new();
            let mut body = if binary {
                l.binary_body()?
            } else {
                String::new()
            };
            let needs_separator = if binary {
                !body.is_empty() && !body.ends_with('\n')
            } else {
                before.as_ref().is_some_and(|b| !b.ends_with(b"\n"))
            };
            if needs_separator && !content.starts_with('\n') {
                chunk.push('\n');
            }
            chunk.push_str(content);
            let entries = sections(&chunk, first, self.numbered, self, &mut Evidence::default())?;
            let bytes = if binary {
                let original = l
                    .steps
                    .first()
                    .and_then(|s| s.binary_source.as_ref())
                    .map_or(title, |s| s.0.as_str());
                if title != original && title != "UnoOne Document" && !title.is_empty() {
                    return Err("Resume with the original title or omit title".into());
                }
                body.push_str(&chunk);
                let lines: Vec<_> = body.lines().map(str::to_owned).collect();
                if t.kind == "pdf" {
                    crate::doc_writer::render_pdf_bytes(original, &lines)?
                } else {
                    crate::doc_writer::render_docx_bytes(&lines)?
                }
            } else {
                let mut combined = before.clone().unwrap_or_default();
                combined.extend_from_slice(chunk.as_bytes());
                combined
            };
            if bytes.len() > t.fence.max_read_bytes().min(t.fence.max_write_bytes()) {
                return Err(HOLD.into());
            }
            let text = verified_document_snapshot(&t.kind, &bytes)?;
            l.steps.push(Step {
                request,
                end: bytes.len(),
                artifact: hash(&bytes),
                extracted: hash(text),
                sections: entries,
                binary_source: binary.then(|| (title.to_owned(), chunk)),
            });
            l.verify(&bytes, self)?;
            check()?;
            l.pending = true;
            save(l)?;
            check()?;
            if before != t.read()? {
                return Err(HOLD.into());
            }
            if !(self.current)() {
                return Err(HOLD.into());
            }
            t.fence
                .write_bytes_atomic(&t.rel, &bytes)
                .map_err(|e| e.to_string())?;
            finish(l, &t.read()?.ok_or(HOLD)?, &mut check, save)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PW: &[u8] = b"synthetic-w07-fixture";
    fn setup() -> (tempfile::TempDir, GrantedFolders) {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        fs::create_dir(&ws).unwrap();
        let _ = Vault::create(&tmp.path().join("vault"), PW).unwrap();
        (
            tmp,
            GrantedFolders::new(vec![RootedFs::new(ws).unwrap()]).unwrap(),
        )
    }
    fn reopen(tmp: &tempfile::TempDir) -> Job<'static> {
        let mut v = Vault::open(&tmp.path().join("vault")).unwrap();
        v.unlock(PW).unwrap();
        Job::new(
            Arc::new(Mutex::new(Some(v))),
            "synthetic",
            "report with 7 sections",
            true,
        )
    }
    fn draft(i: usize) -> String {
        format!(
            "## Section {i}: Series\nRecord {i} -12.34 β {}\n",
            "multilingual evidence ".repeat(500)
        )
    }
    #[test]
    fn w07_named_outline_body_evidence_and_reference_review_survive_restart() {
        use crate::active_task::{
            commit_document_progress, document_job_complete, prepare_document,
        };
        let (tmp, f) = setup();
        let goal = format!("Write a report about {} with 2 references. Sections:\n1. Evidence\n2. Outlook\nRequired phrases: input cost, gross margin", "markets ".repeat(50));
        let vault = reopen(&tmp).vault;
        let state = prepare_document(&vault, "outline", &goal, false)
            .unwrap()
            .unwrap();
        assert_eq!(state.ordered_titles, ["Evidence", "Outlook"]);
        assert_eq!(state.ordered_phrases, ["input cost", "gross margin"]);
        assert_eq!(state.reference_floor, 2);
        let job =
            Job::new(vault.clone(), "outline", &state.binding, true).with_requirements(&state);
        let name = "outline.md";
        let swapped = "## Section 1: Outlook\nSame word count";
        assert!(job.write(&f, name, "", swapped, false, || Ok(())).is_err());
        assert!(f.read_text(name).is_err());
        let head = "## Section 1: Evidence\nGross margin before input cost. https://a.example/x";
        let p = job.write(&f, name, "", head, false, || Ok(())).unwrap();
        assert_eq!((p.matched_phrases, p.reference_markers), (1, 1));
        assert_eq!(
            commit_document_progress(
                &vault,
                "outline",
                &state,
                name,
                1,
                p.words as u32,
                &p.digest,
                (1, 1),
                false
            ),
            1
        );
        drop(job);
        drop(vault);
        let vault = reopen(&tmp).vault;
        let resumed = prepare_document(&vault, "outline", "continue", true)
            .unwrap()
            .unwrap();
        assert_eq!(resumed.ordered_titles, state.ordered_titles);
        assert_eq!(resumed.ordered_phrases, state.ordered_phrases);
        let job =
            Job::new(vault.clone(), "outline", &resumed.binding, true).with_requirements(&resumed);
        let tail =
            "## Section 2: Outlook\nGross margin. https://a.example/x#again https://b.example/";
        let p = job.write(&f, name, "", tail, true, || Ok(())).unwrap();
        assert_eq!((p.matched_phrases, p.reference_markers), (2, 2));
        assert!(!document_job_complete(&resumed, p.words, p.sections));
        assert_eq!(
            commit_document_progress(
                &vault,
                "outline",
                &resumed,
                name,
                2,
                p.words as u32,
                &p.digest,
                (2, 2),
                true
            ),
            1
        );
        let held = prepare_document(&vault, "outline", "continue", true)
            .unwrap()
            .unwrap();
        assert_eq!((held.matched_phrases, held.reference_markers), (2, 2));
        assert!(
            crate::active_task::status_report(&vault, "outline").contains("user review required")
        );
    }

    #[test]
    fn binder09_review_reopens_current_bytes_and_only_closes_the_exact_held_job() {
        use crate::active_task::{
            commit_document_progress, prepare_document, review_document, status_report,
        };
        let (tmp, folders) = setup();
        let vault = reopen(&tmp).vault;
        let goal = "Write a report about markets with 1 reference. Sections: Evidence, Outlook\nRequired phrases: input cost, gross margin";
        let state = prepare_document(&vault, "thread", goal, false)
            .unwrap()
            .unwrap();
        let job = Job::new(vault.clone(), "thread", &state.binding, true).with_requirements(&state);
        let name = "draft.md";
        let head = "## Section 1: Evidence\nInput cost. https://a.example/test\n";
        let p = job
            .write(&folders, name, "", head, false, || Ok(()))
            .unwrap();
        assert_eq!(
            commit_document_progress(
                &vault,
                "thread",
                &state,
                name,
                1,
                p.words as u32,
                &p.digest,
                (p.reference_markers, p.matched_phrases),
                true
            ),
            1
        );
        let scope = || Ok("synthetic-grants:1".to_string());
        assert!(review_document(&vault, "thread", &folders, None, scope).is_err());
        let state = prepare_document(&vault, "thread", "continue", true)
            .unwrap()
            .unwrap();
        let p = job
            .write(
                &folders,
                name,
                "",
                "## Section 2: Outlook\nGross margin.",
                true,
                || Ok(()),
            )
            .unwrap();
        assert_eq!(
            commit_document_progress(
                &vault,
                "thread",
                &state,
                name,
                2,
                p.words as u32,
                &p.digest,
                (p.reference_markers, p.matched_phrases),
                true
            ),
            1
        );
        let preview = review_document(&vault, "thread", &folders, None, scope).unwrap();
        assert_eq!(preview.text, folders.read_text(name).unwrap());
        assert!(status_report(&vault, "thread").contains("user review required"));
        let witness = &preview.witness;
        assert!(review_document(&vault, "other", &folders, Some(witness), scope).is_err());
        assert!(
            review_document(&vault, "thread", &folders, Some(witness), || Ok(
                "different".into()
            ))
            .is_err()
        );
        let mut forged = witness.clone();
        forged.binding.push('x');
        assert!(review_document(&vault, "thread", &folders, Some(&forged), scope).is_err());
        folders
            .write_text_atomic(name, &preview.text.replace("Gross", "False"))
            .unwrap();
        assert!(review_document(&vault, "thread", &folders, Some(witness), scope).is_err());
        folders.write_text_atomic(name, &preview.text).unwrap();
        review_document(&vault, "thread", &folders, Some(witness), scope).unwrap();
        assert!(status_report(&vault, "thread").contains("completed by user review"));
        assert!(review_document(&vault, "thread", &folders, Some(witness), scope).is_err());
        drop(job);
        drop(vault);
        let vault = reopen(&tmp).vault;
        assert!(status_report(&vault, "thread").contains("completed by user review"));
        assert!(review_document(&vault, "thread", &folders, Some(witness), scope).is_err());
    }

    #[test]
    fn w09_clipped_goal_restart_refinement_and_new_destination() {
        use crate::active_task::{
            commit_document_progress, current_goal_leg, mark_refined, prepare_document,
        };
        let (tmp, f) = setup();
        let goal = format!(
            "Write a detailed report about {} in 2 sections with 1500 words",
            "weather ".repeat(60)
        );
        let binding = {
            let vault = reopen(&tmp).vault;
            let state = prepare_document(&vault, "thread", &goal, false)
                .unwrap()
                .unwrap();
            assert!(!current_goal_leg(&vault, "thread").unwrap().contains("1500"));
            let job = Job::new(vault.clone(), "thread", &state.binding, true);
            let p = job
                .write(&f, "first.md", "", &draft(1), false, || Ok(()))
                .unwrap();
            assert_eq!(
                commit_document_progress(
                    &vault,
                    "thread",
                    &state,
                    "first.md",
                    1,
                    p.words as u32,
                    &p.digest,
                    (p.reference_markers, p.matched_phrases),
                    false
                ),
                1
            );
            state.binding
        };
        let vault = reopen(&tmp).vault;
        let prior = prepare_document(&vault, "thread", "continue", true)
            .unwrap()
            .unwrap();
        assert_eq!(prior.target_words, Some(1500));
        assert_eq!(
            mark_refined(&vault, "thread", "extend the report to 1900 words"),
            1
        );
        let state = prepare_document(&vault, "thread", "continue", true)
            .unwrap()
            .unwrap();
        assert_eq!(state.binding, binding);
        assert_eq!(
            (state.target_words, state.target_sections),
            (Some(1900), Some(2))
        );
        let job = Job::new(vault.clone(), "thread", &state.binding, true);
        let p = job
            .write(&f, "first.md", "", &draft(2), true, || Ok(()))
            .unwrap();
        assert_eq!(
            commit_document_progress(
                &vault,
                "thread",
                &prior,
                "first.md",
                2,
                p.words as u32,
                &p.digest,
                (p.reference_markers, p.matched_phrases),
                true
            ),
            0
        );
        assert_eq!(
            commit_document_progress(
                &vault,
                "thread",
                &state,
                "first.md",
                2,
                p.words as u32,
                &p.digest,
                (p.reference_markers, p.matched_phrases),
                true
            ),
            1
        );
        let repeat = prepare_document(&vault, "thread", &goal, false)
            .unwrap()
            .unwrap();
        assert_ne!(repeat.binding, binding);
        Job::new(vault, "thread", &repeat.binding, true)
            .write(&f, "second.md", "", &draft(1), false, || Ok(()))
            .unwrap();
    }

    #[test]
    fn w07_owner_swap_refuses_first_checkpoint_and_read() {
        let (a, folders) = setup();
        let (b, _) = setup();
        let stale = reopen(&a);
        let fresh = reopen(&b);
        let records = || {
            fs::read_dir(b.path().join("vault/VAULT/records"))
                .unwrap()
                .count()
        };
        let before = records();
        *stale.vault.lock().unwrap() = fresh.vault.lock().unwrap().take();
        let name = "owner.docx";
        let text = "## Section 1: Opening\nOnly this body";
        assert!(stale
            .write(&folders, name, "Private", text, false, || Ok(()))
            .is_err());
        assert_eq!(records(), before);
        assert!(!b
            .path()
            .join("vault/VAULT/locks/documents-w07.lock")
            .exists());
        assert!(!a.path().join("workspace").join(name).exists());
        let authorized = Job::new(
            stale.vault.clone(),
            "synthetic",
            "report with 7 sections",
            true,
        );
        authorized
            .write(&folders, name, "Private", text, false, || Ok(()))
            .unwrap();
        assert!(authorized.inspect(&folders, name, None).is_ok());
        assert!(stale.inspect(&folders, name, None).is_err());
        assert!(authorized
            .write(
                &folders,
                name,
                "Changed",
                "## Section 2: More\nDifferent text",
                true,
                || Ok(())
            )
            .is_err());
    }
    #[test]
    fn w07_epoch_revoked_before_save_or_publication() {
        use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
        let (tmp, folders) = setup();
        let epoch = AtomicU64::new(1);
        let base = reopen(&tmp);
        for stop in [1, 2] {
            epoch.store(stop, SeqCst);
            let job = Job::bound(
                base.vault.clone(),
                "epoch",
                &stop.to_string(),
                true,
                &base.owner,
                &base.root,
                || epoch.load(SeqCst) == stop,
            );
            let mut phase = 0;
            assert!(job
                .write(&folders, "stale.md", "", &draft(1), false, || {
                    phase += 1;
                    if phase == stop {
                        epoch.fetch_add(1, SeqCst);
                    }
                    Ok(())
                })
                .is_err());
            assert_eq!(phase, stop);
            assert!(!tmp.path().join("workspace/stale.md").exists());
        }
    }
    #[test]
    fn w07_intervening_edits_hold_publication_and_both_commit_paths() {
        let (tmp, folders) = setup();
        let name = "series.md";
        let first = draft(1);
        let tail = draft(2);
        let expected = first.clone() + &tail;
        let edited = expected.replacen("-12.34", "+12.34", 1);
        let job = reopen(&tmp);
        job.write(&folders, name, "", &first, false, || Ok(()))
            .unwrap();
        drop(job);

        // Inject a separate editor at the last cancellation check before
        // rename, after rename, and while reconciling the published bytes.
        for (stop, restore) in [(2, &first), (3, &expected), (1, &expected)] {
            let job = reopen(&tmp);
            let mut phase = 0;
            let result = job.write(&folders, name, "", &tail, true, || {
                phase += 1;
                if phase == stop {
                    folders.write_text_atomic(name, &edited).unwrap();
                }
                Ok(())
            });
            assert_eq!(result.unwrap_err(), HOLD);
            assert_eq!(phase, stop);
            assert_eq!(folders.read_text(name).unwrap(), edited);
            folders.write_text_atomic(name, restore).unwrap();
            assert!(job.inspect(&folders, name, None).is_err());
            assert!(job
                .write(&folders, name, "", &draft(3), true, || Ok(()))
                .is_err());
        }
        let job = reopen(&tmp);
        let p = job
            .write(&folders, name, "", &tail, true, || Ok(()))
            .unwrap();
        assert_eq!((p.sections, p.digest), (2, hash(&expected)));
        assert_eq!(folders.read_text(name).unwrap(), expected);
    }

    #[test]
    fn w07_restart_both_sides_of_rename_exact_retry_only() {
        let (tmp, f) = setup();
        let name = "reports/series.md";
        let job = reopen(&tmp);
        for (i, stop) in [(1, 2), (2, 3)] {
            let text = draft(i);
            let mut phase = 0;
            let result = job.write(&f, name, "", &text, i > 1, || {
                phase += 1;
                if phase == stop {
                    Err("synthetic stop".into())
                } else {
                    Ok(())
                }
            });
            assert_eq!(result.unwrap_err(), "synthetic stop");
            assert!(job.inspect(&f, name, None).is_err());
            if i == 1 {
                assert!(f.read_text(name).is_err())
            } else {
                assert_eq!(f.read_text(name).unwrap(), draft(1) + &draft(2))
            }
            let restarted = reopen(&tmp);
            assert!(restarted.inspect(&f, name, None).is_err());
            assert!(restarted
                .write(&f, name, "", &draft(i + 1), true, || Ok(()))
                .is_err());
            assert_eq!(
                restarted
                    .write(&f, name, "", &text, i > 1, || Ok(()))
                    .unwrap()
                    .sections,
                i
            );
            assert!(restarted
                .write(&f, name, "", &text, i > 1, || Ok(()))
                .is_err());
        }
        let restarted = reopen(&tmp);
        let expected = (1..=7).map(draft).collect::<String>();
        assert!(expected.len() > 65536);
        for bad in [
            draft(4),
            draft(2),
            "## Section 3: Empty".into(),
            draft(1).replace("Section 1", "Section 3"),
        ] {
            assert!(restarted
                .write(&f, name, "", &bad, true, || Ok(()))
                .is_err());
        }
        assert!(restarted
            .write(&f, "wrong.txt", "", &draft(3), true, || Ok(()))
            .is_err());
        assert!(restarted
            .write(&f, "../other.md", "", &draft(3), true, || Ok(()))
            .is_err());
        for i in 3..=7 {
            restarted
                .write(&f, name, "", &draft(i), true, || Ok(()))
                .unwrap();
        }
        assert_eq!(f.read_text(name).unwrap(), expected);
        let p = restarted
            .inspect(&f, name, Some(("", &draft(7), true)))
            .unwrap();
        assert_eq!((p.sections, p.words, p.digest), (7, 7028, hash(&expected)));
        assert!(restarted
            .inspect(&f, name, Some(("", &draft(6), true)))
            .is_err());
        for bad in [
            expected.replacen("-12.34", "+12.34", 1),
            expected.replace(&draft(3), ""),
            expected.replace(&draft(4), &draft(5)),
            expected.replace(&(draft(4) + &draft(5)), &(draft(5) + &draft(4))),
        ] {
            assert!(bad.ends_with(&draft(7)));
            f.write_text_atomic(name, &bad).unwrap();
            assert!(restarted.inspect(&f, name, None).is_err());
            assert!(restarted
                .write(&f, name, "", &draft(8), true, || Ok(()))
                .is_err());
            assert_eq!(f.read_text(name).unwrap(), bad);
        }
    }
    #[test]
    fn w07_real_binary_snapshot_order_title_exclusion_and_tamper() {
        let (tmp, f) = setup();
        let base = reopen(&tmp);
        for kind in ["docx", "pdf"] {
            let job = Job::new(base.vault.clone(), kind, "report with 7 sections", true);
            let name = format!("document.{kind}");
            let title = "Not Counted As Prose";
            assert!(job
                .write(
                    &f,
                    &name,
                    title,
                    "## Section 2: Wrong\nfragment",
                    false,
                    || Ok(())
                )
                .is_err());
            assert!(f.read_text(&name).is_err());
            let content = (1..=7)
                .map(|i| {
                    format!(
                        "## Section {i}: Series\nRecord {i} -12.34 {}\n",
                        "long line ".repeat(140)
                    )
                })
                .collect::<String>();
            let p = job
                .write(&f, &name, title, &content, false, || Ok(()))
                .unwrap();
            assert_eq!((p.sections, p.words), (7, 1981));
            assert_eq!(
                job.inspect(&f, &name, Some((title, &content, false)))
                    .unwrap()
                    .digest,
                p.digest
            );
            drop(job);
            let job = Job::new(reopen(&tmp).vault, kind, "report with 7 sections", true);
            assert!(job
                .write(
                    &f,
                    &name,
                    title,
                    "## Section 9: Skip\nBody",
                    true,
                    || Ok(())
                )
                .is_err());
            let extra = "## Section 8: Extra\nBody";
            let p = job
                .write(&f, &name, "UnoOne Document", extra, true, || Ok(()))
                .unwrap();
            assert_eq!((p.sections, p.words), (8, 1982));
            let bytes = f.read_bytes_bounded(&name, 1024 * 1024).unwrap();
            let text = verified_document_snapshot(kind, &bytes).unwrap();
            assert!(crate::doc_writer::ordered_binary_text(
                kind,
                title,
                &(content + extra),
                &text
            ));
            let mut changed = f.read_bytes_bounded(&name, 1024 * 1024).unwrap();
            changed.push(0);
            f.write_bytes_atomic(&name, &changed).unwrap();
            assert!(job.inspect(&f, &name, None).is_err());
        }
    }
}
