//! Local Chat: postings suggest subjects, never source authority. An encrypted
//! receipt records the latest accepted capture per label/file and platform.
//! No plaintext paths in catalog metadata, UI hits, exports, or model context.
use super::*;
use knowledge::{ControlDomain::SourceReceipt, KnowledgeStoreError as StoreError};
use std::path::Path;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    platform: String,
    // Pasted notes are snapshots; retain the label and digest, not a second copy.
    locator: DistillSource,
    sha: String,
}
fn source_id(source: &DistillSource) -> String {
    let key = match source {
        DistillSource::PastedText { label, .. } => label.clone(),
        DistillSource::LocalFile { root, path } => format!("{}\n{}", root.to_string_lossy(), path),
    };
    format!("local:{}", &knowledge::digest(key.as_bytes())[..16])
}
fn address(id: &str, platform: &str) -> String {
    knowledge::namespaced_uuid(format!("pai.chat.capture.v1\0{platform}\0{id}").as_bytes())
}
pub(crate) fn publish(
    store: &EvidenceVault,
    source: &DistillSource,
    sha: &str,
    platform: &str,
) -> Result<()> {
    let locator = match source {
        DistillSource::PastedText { label, .. } => DistillSource::PastedText {
            label: label.clone(),
            text: String::new(),
        },
        other => other.clone(),
    };
    let capture = Capture {
        platform: platform.into(),
        locator,
        sha: sha.into(),
    };
    let uuid = address(&source_id(source), platform);
    store
        .with_vault(|v| {
            let tag =
                knowledge::sign_binding(v, SourceReceipt, &knowledge::control_bytes(&capture)?)?;
            knowledge::write_control_record(v, &uuid, &knowledge::control_bytes(&(capture, tag))?)
        })
        .map_err(store_error)
}

fn words(text: &str, evidence_only: bool) -> BTreeSet<String> {
    let stop = "a an the what which who when where why how much does did do is was were are of in on at to with for about from our your my i we me and or please tell show give can could you would should this that it according using use based saved private memory remember recall knowledge note notes say says document file current previous earlier find explain";
    let wrappers = "local vault evidence record records source sources cite citation only excerpt stored latest again starts begins depart located happen scheduled take place time location id remind base";
    let raw = text.chars().take(512).collect::<String>();
    lexical_terms(&raw)
        .into_iter()
        .map(|s| s.trim_matches(':').to_owned())
        .filter(|s| {
            s.chars().count() >= 2
                && s.len() <= 64
                && !stop.split_whitespace().any(|w| w == s)
                && (!evidence_only || !wrappers.split_whitespace().any(|w| w == s))
        })
        .take(16)
        .collect()
}
impl KnowledgeService {
    fn current_capture(
        &self,
        id: &str,
        platform: &str,
        granted: &impl Fn(&Path, &str) -> bool,
    ) -> Result<Option<TrustedSource>> {
        let capture = self
            .store
            .with_vault(|v| {
                let uuid = address(id, platform);
                let Some((meta, bytes)) = knowledge::optional_record(v, &uuid)? else {
                    return Ok(None);
                };
                knowledge::check_metadata(&meta, &uuid, &bytes)?;
                let (capture, tag): (Capture, String) =
                    serde_json::from_slice(&bytes).map_err(|_| StoreError::Corrupt)?;
                knowledge::verify_binding(
                    v,
                    SourceReceipt,
                    &knowledge::control_bytes(&capture)?,
                    &tag,
                )?;
                if capture.platform != platform || source_id(&capture.locator) != id {
                    return Err(StoreError::Corrupt);
                }
                Ok(Some(capture))
            })
            .map_err(store_error)?;
        let Some(c) = capture else { return Ok(None) };
        if self.config.excluded_sha256.contains(&c.sha)
            || distiller::held_out_name(&self.config.excluded_name_markers, &c.locator)
        {
            return Ok(None);
        }
        if let DistillSource::LocalFile { root, path } = &c.locator {
            if !granted(root, path) {
                return Ok(None);
            }
            let Ok(bytes) = distiller::read_source(&self.config, &c.locator) else {
                return Ok(None);
            };
            if bytes.len() > distiller::MAX_TOTAL_BYTES
                || knowledge::digest(&bytes) != c.sha
                || !granted(root, path)
            {
                return Ok(None);
            }
        }
        Ok(Some(TrustedSource {
            source_id: id.into(),
            source_version: c.sha.clone(),
            source_commit: c.sha.clone(),
            file_digest: c.sha,
        }))
    }

    /// Controller-only: `granted` must re-check the live desktop grant and
    /// relative path. Nothing in the model/user query supplies filesystem paths.
    pub fn chat_current(
        &self,
        text: &str,
        platform: &str,
        kinds: Vec<KnowledgeKind>,
        granted: impl Fn(&Path, &str) -> bool,
    ) -> Result<KnowledgeSearchView> {
        self.chat_lookup(text, platform, kinds, granted, false)
            .map(|(_, view)| view)
    }

    /// `None` means no indexed subject. Some(empty) is a terminal hold, not
    /// permission to fall back to history, another source or model guesses.
    /// The flag is host-only, never a new serialized historical search result.
    pub fn chat_evidence(
        &self,
        text: &str,
        platform: &str,
        granted: impl Fn(&Path, &str) -> bool,
    ) -> Result<Option<KnowledgeSearchView>> {
        let (known, view) =
            self.chat_lookup(text, platform, vec![KnowledgeKind::Evidence], granted, true)?;
        Ok(known.then_some(view))
    }

    fn chat_lookup(
        &self,
        text: &str,
        platform: &str,
        kinds: Vec<KnowledgeKind>,
        granted: impl Fn(&Path, &str) -> bool,
        evidence_only: bool,
    ) -> Result<(bool, KnowledgeSearchView)> {
        let terms = words(text, evidence_only);
        let epoch = self.epoch.load(Ordering::SeqCst);
        let discover = || self.retriever.chat_subjects(&terms, platform);
        let subjects = match discover() {
            Err(
                RetrievalError::StaleIndex
                | RetrievalError::UninitializedIndex
                | RetrievalError::LegacyIndex,
            ) => {
                self.rebuild_index()?;
                discover()
            }
            other => other,
        }
        .map_err(retrieval_error)?;
        let known = !subjects.is_empty();
        let strongest = subjects.first().map_or(0, |s| s.2.len());
        let mut published_generation = None;
        let mut result = KnowledgeSearchView {
            index: IndexState::Fresh,
            hits: vec![],
            normalization: normalization_for(&terms.into_iter().collect::<Vec<_>>().join(" ")),
            note: "Current source match only".into(),
        };
        for (id, digest, matched) in subjects {
            // Never replace a withdrawn close match with a weaker distractor.
            if evidence_only && matched.len() < strongest {
                break;
            }
            let Some(trusted) = self.current_capture(&id, platform, &granted)? else {
                continue;
            };
            if digest != trusted.file_digest {
                continue;
            }
            let view = self
                .retriever
                .search(&RetrievalQuery {
                    text: matched.join(" "),
                    kind: QueryKind::Terms,
                    platform: platform.into(),
                    mode: RecallMode::Current,
                    trusted_source: Some(trusted.clone()),
                    topic: None,
                    candidate_limit: knowledge::MAX_TARGETED_CANDIDATES,
                    result_limit: 16,
                    context_chars: 16384,
                    snippet_chars: 32,
                })
                .map_err(retrieval_error)?;
            let refs: Vec<_> = view
                .hits
                .iter()
                .filter(|h| {
                    kinds.contains(&h.reference.kind)
                        && h.reference.kind != KnowledgeKind::Candidate
                })
                .take(3)
                .map(|h| h.reference.clone())
                .collect();
            if refs.is_empty() {
                continue;
            }
            let selected = self.store.read_targeted(&refs).map_err(store_error)?;
            if selected.catalog_generation != view.catalog_generation {
                return Err(KnowledgeError::Conflict);
            }
            if self.current_capture(&id, platform, &granted)?.as_ref() != Some(&trusted) {
                continue;
            }
            for item in selected.items {
                let record = &item.stored.record;
                if !item.active
                    || item.contradictory
                    || record.header().metadata.privacy != KnowledgePrivacy::Private
                {
                    continue;
                }
                let body = match record {
                    KnowledgeRecord::Evidence(e) if e.evidence_kind == EvidenceKind::Artifact => {
                        &e.content
                    }
                    KnowledgeRecord::VerifiedPattern(p) => &p.statement,
                    KnowledgeRecord::ApprovedProcedure(p) => &p.outcome.postconditions,
                    _ => continue,
                };
                let snippet = passage(body, &matched);
                if evidence_only {
                    // Topics, labels and identifiers can generate postings, but
                    // only visible text qualifies as a cited passage. Require all
                    // significant query tokens, including disambiguating names.
                    let visible = lexical_terms(&snippet);
                    if !result
                        .normalization
                        .terms
                        .iter()
                        .all(|t| visible.contains(t))
                    {
                        continue;
                    }
                }
                if published_generation
                    .replace(view.catalog_generation)
                    .is_some_and(|previous| previous != view.catalog_generation)
                {
                    return Err(KnowledgeError::Conflict);
                }
                result.hits.push(KnowledgeHitView {
                    reference: item.stored.mapping.reference.clone(),
                    kind: record.kind(),
                    title: title_of(body),
                    snippet,
                    source: badge(&record.header().metadata),
                    active: true,
                    contradictory: false,
                    invalidated: false,
                    mode: RecallMode::Current,
                    why_recalled: "Live capture fence; active logical head".into(),
                });
            }
            if result.hits.len() >= 3 {
                break;
            }
        }
        // Grants and filesystem checks run outside the vault mutex. Reject
        // even the last candidate if a concurrent invalidation landed there.
        if let Some(expected) = published_generation {
            let generation = self
                .store
                .with_vault(|v| Ok(knowledge::load_catalog(v)?.0.generation))
                .map_err(store_error)?;
            if expected != generation {
                return Err(KnowledgeError::Conflict);
            }
        }
        if epoch != self.epoch.load(Ordering::SeqCst) {
            return Err(KnowledgeError::Locked);
        }
        result.hits.truncate(3);
        Ok((known, result))
    }
}
fn passage(content: &str, terms: &[String]) -> String {
    let clean = display_text(content, distiller::MAX_CHUNK_BYTES);
    // Prefer coverage, then context on BOTH sides of the match. First-window
    // tie breaking could retain every query word and clip the answer itself.
    let chars: Vec<_> = clean.chars().collect();
    let cap = MAX_SNIPPET_CHARS;
    if chars.len() <= cap {
        return clean;
    }
    let last = chars.len() - cap;
    let mut offset = 0;
    let mut best = (0, 0, 0, 0);
    for start in (0..=last)
        .step_by((cap / 6).max(1))
        .chain(std::iter::once(last))
    {
        let span = &chars[start..start + cap];
        let score = |v: &[char]| {
            let tokens = lexical_terms(&v.iter().collect::<String>());
            terms.iter().filter(|t| tokens.contains(t)).count()
        };
        let ranking = (
            score(span),
            score(&span[cap / 5..cap * 4 / 5]),
            score(&span[cap / 3..cap * 2 / 3]),
            usize::from(start == 0 || start == last),
        );
        // Store the winning offset separately; equal scores retain source order.
        if ranking > best {
            best = ranking;
            offset = start;
        }
    }
    chars[offset..offset + cap].iter().collect()
}
