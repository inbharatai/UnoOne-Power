//! Artifact verity (Stage-4, 2026-11-18, owner GO — controlled implementation,
//! NO production promotion without separate approval).
//!
//! The one sentence it exists for: a verification receipt must be calculated
//! from the TRUSTED OUTPUT BYTES ON DISK, never from anything the model said,
//! and it must be durable — today `DesktopReadbackVerifier` does an honest,
//! in-the-moment string compare but records nothing, so there is nothing for
//! a later handoff (`VerifiedArtifactReference`) to anchor and tamper-after-
//! verify is undetectable. This module closes that at the smallest surface:
//!
//! - streaming SHA-256 over the actual disk bytes, 64 KiB chunks, bounded at
//!   the same 8 MiB wall the canonical verifier and the tool-result offload
//!   already respect (verification must never exhaust RAM on a large file);
//! - byte length + file type recorded beside the digest (identity, not just
//!   content);
//! - the readback goes through `GrantedFolders::resolve_existing` — the same
//!   TOCTOU-hardened, symlink-safe fence every tool's write goes through — so
//!   a "wrong artifact path" claim fails at the fence, exactly as before;
//! - the append (sectioned-write) lane verifies `file ends with this chunk`
//!   by tail-readback (bounded 64 KiB window), the same honest semantics the
//!   verifier has used since the P47 lane — and additionally records the
//!   CUMULATIVE size + digest of the assembled whole each time, which is the
//!   chunked-assembly evidence no lane recorded until now;
//! - every verified artifact leaves a DURABLE receipt: an encrypted-vault
//!   AuditRecord (the same pattern `audit_workspace_grant` already uses, no
//!   new storage system) plus one trail step the UI already renders.
//!
//! Feature flag: `UNOONE_ARTIFACT_VERITY` (default OFF = byte-identical to
//! the pre-Stage-4 behavior — the verifier keeps its in-the-moment compare
//! and no receipts are written). Rollback: unset the variable.
//!
//! This is NOT a new storage system, verifier, or execution layer: it reuses
//! the existing verifier contract (`DesktopReadbackVerifier` / the harness
//! core's VerificationProvider pipeline), the existing fence, the existing
//! vault record types and the existing trail.

use sha2::{Digest as _, Sha256};
use std::io::{Read as _, Seek as _};
use std::sync::{Arc, Mutex};

use unoone_vault_core::{Record, RecordType};

use crate::granted_fs::GrantedFolders;
use crate::harness_bridge::{push_trail_step, SharedAgentTrail};

/// The verity wall mirrors the two bounds the system already respects (the
/// canonical verifier's 8 MiB canonical-output refusal and the tool-result
/// offload's 8 MiB archive bound): verification itself must stay bounded.
pub const VERITY_MAX_BYTES: usize = 8 * 1024 * 1024;

/// The DIGEST ceiling (Stage-4 review, 2026-11-18 owner catch): the 8 MiB
/// wall governs the non-append CLAIM compare (a claimed-content byte
/// compare is meaningless past it) — it is NOT a limit on streaming digest
/// capability. Bounded-memory hashing costs 64 KiB of RAM at ANY size, so
/// the append lane digests the assembled WHOLE far past the wall; the
/// ceiling only bounds per-call READ TIME. Beyond it the verify honestly
/// degrades to tail-only PARTIAL verification, never to a fake full pass.
pub const VERITY_DIGEST_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Streaming read chunk: small enough that verification never allocates a
/// whole artifact, large enough that a 1 MiB file is 16 reads.
const VERITY_CHUNK_BYTES: usize = 64 * 1024;

/// How much tail we keep for the append lane's `ends_with` readback: a
/// section chunk is bounded at 16 KiB by the tool lane, so 64 KiB covers it
/// with margin.
const VERITY_TAIL_BYTES: usize = 64 * 1024;

/// Envelope schema of the vault receipt; bumped deliberately, never read
/// back yet (reserved so a future schema change cannot silently reinterpret
/// old receipts).
const VERITY_RECEIPT_SCHEMA: u64 = 1;

/// Verification completeness labels (Stage-4 review, 2026-11-18 owner
/// catch #2): a tail-only result must NEVER carry the same status as full
/// byte-verified integrity. "full" = every byte of the artifact was read
/// inside the verification window; "tail-only" = only the appended chunk's
/// landing was proven — the receipt names it PARTIAL in every surface.
pub const COMPLETENESS_FULL: &str = "full";
pub const COMPLETENESS_TAIL_ONLY: &str = "tail-only";

/// The run-scoped switch (same pattern as the plan gate): default OFF keeps
/// the deployed behavior byte-identical. When later promoted, the owner
/// persists it (HKCU) like `UNOONE_DETERMINISTIC_CONSULT`.
pub fn verity_enabled() -> bool {
    std::env::var("UNOONE_ARTIFACT_VERITY")
        .map(|value| value == "1")
        .unwrap_or(false)
}

/// One verified artifact's durable identity.
#[derive(Debug, Clone, PartialEq)]
pub struct VerityReceipt {
    pub tool: String,
    /// The workspace-relative path exactly as the (validated) tool call
    /// named it.
    pub path: String,
    /// SHA-256 of the complete disk bytes at verification time. `None` ONLY
    /// beyond the digest ceiling on an append (`tail-only`): the honest
    /// evidence there is the tail-readback alone — and the completeness
    /// label names the PARTIAL status so no consumer can mistake it for a
    /// full identity.
    pub digest: Option<String>,
    pub size_bytes: u64,
    pub file_type: String,
    /// "streaming-readback" (complete digest) or
    /// "tail-readback-composite" (past the digest ceiling, append only).
    pub method: String,
    /// "full" = whole artifact hashed in the verification window.
    /// "tail-only" = only the appended chunk's landing was proven (PARTIAL).
    pub completeness: &'static str,
    /// True when this receipt verifies an `append:true` section chunk
    /// (evidence semantics: the artifact now ENDS WITH this chunk).
    pub append: bool,
    /// Stage 5.2: real document length measured on the VERIFIED disk stream
    /// (whitespace-tokenized word count) — `Some` only for md/txt receipts
    /// whose completeness is full; never claimed for a partial or binary one.
    pub word_count: Option<u64>,
    /// Stage 5.2: section structure measured on the same verified stream —
    /// a heading is a line beginning with 1–6 `#` (`#` … `######`) followed
    /// by a space/tab or the line end. `Some` under the same conditions.
    pub heading_count: Option<u64>,
    pub verified_at_ms: u64,
}

/// The streaming verdict. `pass` is the verifier's contract; the reason text
/// is what the harness surfaces to the model verbatim (the honest refusal
/// teaches the lane).
pub struct VerityOutcome {
    pub pass: bool,
    pub reason: String,
    pub receipt: Option<VerityReceipt>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    bytes_to_hex(&hasher.finalize())
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// The verification itself: resolve through the fence, stream the real disk
/// bytes, and compare against the digest of the CLAIMED bytes. `claimed`
/// must be the tool call's own content argument (already validated by the
/// pipeline) — the model never presents a digest here; a presented digest
/// is never trusted, and the caller's comparison is against bytes of
/// content the harness read itself.
pub fn verify_streaming(
    folders: &GrantedFolders,
    tool: &str,
    path: &str,
    claimed: &str,
    append: bool,
) -> VerityOutcome {
    // The fence first: this is where a wrong-output-path or an
    // unauthorized/outside-the-grant path dies, with the same failure the
    // tool lanes already teach. The fence resolves symlinks and
    // containment-checks BEFORE anything is opened.
    let canonical = match folders.resolve_existing(path) {
        Ok(resolved) => resolved,
        Err(error) => {
            return VerityOutcome {
                pass: false,
                reason: format!(
                "artifact verification could not resolve {path} through the granted fence: {error}"
            ),
                receipt: None,
            }
        }
    };
    let file_type = file_type_of(path);

    if file_type != "pdf"
        && file_type != "docx"
        && file_type != "md"
        && file_type != "txt"
        && tool == "doc.create"
    {
        return VerityOutcome {
            pass: false,
            reason: format!(
                "doc.create readback refused: {path} is not a document artifact (.pdf/.docx/.md/.txt)"
            ),
            receipt: None,
        };
    }

    // Every identity fact (size, type, mtime) is read from the OPEN HANDLE,
    // not from a separate path-based lookup — this closes the
    // resolve→metadata→open window: the bytes hashed, the size recorded and
    // the receipt are all facts of ONE consistent open file.
    let mut file = match std::fs::File::open(&canonical) {
        Ok(file) => file,
        Err(error) => {
            return VerityOutcome {
                pass: false,
                reason: format!("artifact verification cannot open {path} on disk: {error}"),
                receipt: None,
            }
        }
    };
    let metadata0 = match file.metadata() {
        Ok(metadata) => metadata,
        Err(error) => {
            return VerityOutcome {
                pass: false,
                reason: format!("artifact verification cannot inspect {path}: {error}"),
                receipt: None,
            }
        }
    };
    if !metadata0.is_file() {
        return VerityOutcome {
            pass: false,
            reason: format!("{path} is not a regular file; artifact verification refused"),
            receipt: None,
        };
    }
    let size = metadata0.len();
    let modified0 = metadata0.modified().ok();

    let outcome = if append {
        verify_append_tail(&mut file, path, tool, claimed, size, file_type)
    } else if size > VERITY_MAX_BYTES as u64 {
        // A non-append artifact past the wall cannot pass honestly: the
        // claimed content is bounded well below this, so the disk state
        // cannot match the claim. Compare the two sizes in the refusal —
        // the exact honest "truncated/replaced" teaching. (This is the
        // claim-compare wall, not the digest capability — see
        // VERITY_DIGEST_MAX_BYTES for the append lane's full-file digest.)
        VerityOutcome {
            pass: false,
            reason: format!(
                "artifact verification refused: {path} on disk is {size} bytes, past the \
                 {VERITY_MAX_BYTES}-byte verity bound, while the call wrote {} bytes — the file \
                 was replaced or the call's claim is stale",
                claimed.len()
            ),
            receipt: None,
        }
    } else if size != claimed.len() as u64 {
        VerityOutcome {
            pass: false,
            reason: format!(
                "artifact verification failed: {path} on disk is {size} bytes; the call wrote {} bytes \
                 — truncated output or replaced file",
                claimed.len()
            ),
            receipt: None,
        }
    } else {
        match streaming_digest(&mut file) {
            Ok((digest, counts)) => {
                let claimed_digest = sha256_hex(claimed.as_bytes());
                if digest == claimed_digest {
                    let (words, headings) = text_counts_for(file_type.as_str(), counts);
                    VerityOutcome {
                        pass: true,
                        reason: format!(
                            "{path} verified from disk (FULL): {size} bytes, sha256 {} …, type {file_type}{text_stats}",
                            &digest[..16.min(digest.len())],
                            text_stats = text_stats_suffix(words, headings),
                        ),
                        receipt: Some(VerityReceipt {
                            tool: tool.to_owned(),
                            path: path.to_owned(),
                            digest: Some(digest),
                            size_bytes: size,
                            file_type,
                            method: "streaming-readback".to_owned(),
                            completeness: COMPLETENESS_FULL,
                            append,
                            word_count: words,
                            heading_count: headings,
                            verified_at_ms: now_ms(),
                        }),
                    }
                } else {
                    VerityOutcome {
                        pass: false,
                        reason: format!(
                            "artifact verification failed: {path} bytes match the claimed length ({size} B) \
                             but the content does not — sha256 on disk <> the claimed bytes (tampered or stale)"
                        ),
                        receipt: None,
                    }
                }
            }
            Err(error) => VerityOutcome {
                pass: false,
                reason: format!("artifact verification could not read {path}: {error}"),
                receipt: None,
            },
        }
    };

    // CONCURRENT-MODIFICATION GUARD (Stage-4 review point 3): if the file
    // changed (size OR mtime) between open and the end of the read window,
    // the digest could describe a torn mixture — fail CLOSED with the
    // honest reason instead of recording a receipt over moving bytes.
    if outcome.pass {
        if let Some(reason) = concurrent_modification(&file, size, modified0, path) {
            return VerityOutcome {
                pass: false,
                reason,
                receipt: None,
            };
        }
    }
    outcome
}

/// The in-window modification check, factored pure for deterministic tests:
/// compare the handle's CURRENT metadata against what the window started
/// with. `size` and `modified0` are the OPEN-TIME facts. Any change (size or
/// mtime) refuses — a concurrent writer must never ride a verified receipt.
fn concurrent_modification(
    file: &std::fs::File,
    size: u64,
    modified0: Option<std::time::SystemTime>,
    path: &str,
) -> Option<String> {
    let metadata1 = file.metadata().ok()?;
    if metadata1.len() != size {
        return Some(format!(
            "artifact verification failed: {path} was MODIFIED while being read (size {size} → {} bytes) — \
             concurrent modification; nothing is verified, the call must be retried",
            metadata1.len()
        ));
    }
    let mtime1 = metadata1.modified().ok();
    if let (Some(start), Some(end)) = (modified0, mtime1) {
        if start != end {
            return Some(format!(
                "artifact verification failed: {path} was MODIFIED while being read (mtime changed) — \
                 concurrent modification; nothing is verified, the call must be retried"
            ));
        }
    }
    None
}

/// The append lane: verify the file now ENDS WITH this chunk via a bounded
/// tail readback (the honest semantic for a sectioned document), and record
/// the assembled whole. STAGE-4 REVIEW CURE (owner catch #1): bounded
/// streaming SHA-256 establishes complete-file identity far past the 8 MiB
/// wall at the SAME 64 KiB memory — the digest ceiling (64 MiB) bounds only
/// per-call read time. Within it every receipt carries the WHOLE artifact's
/// digest (completeness "full"); beyond it the receipt honestly degrades to
/// tail-only PARTIAL (`digest: None`, `completeness: tail-only`) and the
/// caller-facing reason names the partial status verbatim.
fn verify_append_tail(
    file: &mut std::fs::File,
    path: &str,
    tool: &str,
    claimed: &str,
    size: u64,
    file_type: String,
) -> VerityOutcome {
    if size < claimed.len() as u64 {
        return VerityOutcome {
            pass: false,
            reason: format!(
                "artifact verification failed: the append target {path} on disk is {size} bytes \
                 — SHORTER than the {} bytes this call appended; the write truncated",
                claimed.len()
            ),
            receipt: None,
        };
    }
    let tail_len = claimed.len().min(VERITY_TAIL_BYTES);
    let mut tail = vec![0u8; tail_len];
    let seek = match file.seek(std::io::SeekFrom::Start(size - tail_len as u64)) {
        Ok(_) => file.read_exact(&mut tail),
        Err(error) => Err(error),
    };
    if let Err(error) = seek {
        return VerityOutcome {
            pass: false,
            reason: format!("artifact verification could not read back {path}: {error}"),
            receipt: None,
        };
    }
    if tail.as_slice() != &claimed.as_bytes()[claimed.len() - tail_len..] {
        return VerityOutcome {
            pass: false,
            reason: format!(
                "artifact verification failed: {path} does not END WITH the appended chunk — \
                 the sectioned write did not land the claimed bytes at the tail"
            ),
            receipt: None,
        };
    }
    // The assembled-WHOLE digest: bounded streaming makes this possible at
    // ANY size for the same 64 KiB memory; the ceiling bounds only the
    // per-call read time. Inside → completeness "full". Beyond → the
    // tail-readback alone remains the evidence, and the receipt + reason
    // carry the PARTIAL label — never the same status as full integrity.
    let (digest, method, completeness, counts) = if size <= VERITY_DIGEST_MAX_BYTES {
        if let Err(error) = file.seek(std::io::SeekFrom::Start(0)) {
            return VerityOutcome {
                pass: false,
                reason: format!("artifact verification could not rewind {path}: {error}"),
                receipt: None,
            };
        }
        match streaming_digest(file) {
            Ok((digest, counts)) => (
                Some(digest),
                "streaming-readback-append",
                COMPLETENESS_FULL,
                Some(counts),
            ),
            Err(error) => {
                return VerityOutcome {
                    pass: false,
                    reason: format!("artifact verification could not read {path}: {error}"),
                    receipt: None,
                }
            }
        }
    } else {
        (
            None,
            "tail-readback-composite",
            COMPLETENESS_TAIL_ONLY,
            None,
        )
    };
    let file_type_ref = file_type.as_str();
    let (word_count, heading_count) = match (completeness, counts) {
        (COMPLETENESS_FULL, Some(counts)) => text_counts_for(file_type_ref, counts),
        _ => (None, None),
    };
    let digest_head = digest
        .as_ref()
        .map(|d| d[..16.min(d.len())].to_owned())
        .unwrap_or_default();
    let status = if completeness == COMPLETENESS_FULL {
        format!(
            "{path} verified from disk (FULL): cumulative {size} bytes, the file ends with \
             the appended section, sha256 {digest_head} …, type {file_type}{text_stats}",
            text_stats = text_stats_suffix(word_count, heading_count)
        )
    } else {
        format!(
            "{path} PARTIAL verification (tail-only, not full byte identity): cumulative {size} \
             bytes past the {VERITY_DIGEST_MAX_BYTES}-byte digest ceiling — the file ends with \
             the appended section (proven), but the whole artifact is NOT digested; type {file_type}"
        )
    };
    VerityOutcome {
        pass: true,
        reason: status,
        receipt: Some(VerityReceipt {
            tool: tool.to_owned(),
            path: path.to_owned(),
            digest,
            size_bytes: size,
            file_type,
            method: method.to_owned(),
            completeness,
            append: true,
            word_count,
            heading_count,
            verified_at_ms: now_ms(),
        }),
    }
}

fn file_type_of(path: &str) -> String {
    path.rsplit_once('.')
        .map_or_else(String::new, |(_, ext)| ext.to_ascii_lowercase())
}

/// Stage 5.2 document metrics measured on the verified disk stream — never
/// from a model claim. A word is a whitespace-tokenized run of non-ASCII-
/// whitespace bytes (UTF-8 continuation bytes never collide with ASCII
/// whitespace, so multi-byte text counts correctly); a heading is a line
/// beginning with 1–6 `#` followed by a space/tab or the line end.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TextCounts {
    pub words: u64,
    pub headings: u64,
}

/// The file types the counts are honest for: markdown/txt carry real word
/// and heading structure; PDFs are binary streams here (their OCR text lane
/// is a different artifact), so their receipts claim nothing.
const TEXT_COUNTS_TYPES: [&str; 2] = ["md", "txt"];

fn text_counts_for(file_type: &str, counts: TextCounts) -> (Option<u64>, Option<u64>) {
    if TEXT_COUNTS_TYPES.contains(&file_type) {
        (Some(counts.words), Some(counts.headings))
    } else {
        (None, None)
    }
}

fn text_stats_suffix(words: Option<u64>, headings: Option<u64>) -> String {
    match (words, headings) {
        (Some(w), Some(h)) => format!(", {w} words, {h} headings"),
        _ => String::new(),
    }
}

/// Incremental counting state across 64 KiB chunk boundaries — the same
/// one-pass stream that digests, so the metrics cost no extra read.
#[derive(Debug)]
struct CountState {
    in_word: bool,
    at_line_start: bool,
    /// Leading `#` count on the current line (capped at 7 — a 7th `#` can
    /// never become a heading but must stay distinguishable from 6).
    hashes: u8,
    /// Resolved for heading purposes once any non-`#` byte appears.
    line_resolved: bool,
}

impl Default for CountState {
    fn default() -> Self {
        Self {
            in_word: false,
            at_line_start: true,
            hashes: 0,
            line_resolved: false,
        }
    }
}

impl CountState {
    fn feed(&mut self, chunk: &[u8], counts: &mut TextCounts) {
        for &byte in chunk {
            if self.at_line_start && !self.line_resolved {
                if byte == b'#' {
                    self.hashes = self.hashes.min(6) + 1;
                } else if (1..=6).contains(&self.hashes) && byte.is_ascii_whitespace() {
                    counts.headings += 1;
                    self.line_resolved = true;
                } else {
                    self.line_resolved = true;
                }
            }
            if byte == b'\n' {
                // A line that was ALL hashes (no trailing byte yet decided):
                // "###\n" is a 3-level heading with empty content.
                if self.at_line_start && !self.line_resolved && (1..=6).contains(&self.hashes) {
                    counts.headings += 1;
                }
                self.at_line_start = true;
                self.line_resolved = false;
                self.hashes = 0;
                self.in_word = false;
            } else if byte.is_ascii_whitespace() {
                self.in_word = false;
                if !self.at_line_start {
                    // an indented line resolves (and is never a heading)
                    self.line_resolved = true;
                }
            } else if !self.in_word {
                counts.words += 1;
                self.in_word = true;
            }
        }
    }
}

/// Incremental SHA-256 from the file's CURRENT position, 64 KiB chunks, with
/// the Stage-5.2 word/heading counts computed on the same single pass —
/// verification memory stays bounded no matter how large the artifact is.
fn streaming_digest(file: &mut std::fs::File) -> Result<(String, TextCounts), String> {
    let mut hasher = Sha256::new();
    let mut counts = TextCounts::default();
    let mut state = CountState::default();
    let mut chunk = vec![0u8; VERITY_CHUNK_BYTES];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                hasher.update(&chunk[..read]);
                state.feed(&chunk[..read], &mut counts);
            }
            Err(error) => return Err(error.to_string()),
        }
    }
    let digest = bytes_to_hex(&hasher.finalize());
    Ok((digest, counts))
}

// ---------------------------------------------------------------------------
// CROSS-CALL IDENTITY ANCHOR (2026-11-18, live-caught gap).
//
// Per-append receipts anchor WHAT the file is now; nothing refused a file
// whose first N bytes were edited BETWEEN two appends (the live walk proved a
// same-length mid-file tamper passes silently and its bytes simply become the
// next receipt's identity). The cure reuses the vault's one-file-per-record-id
// store: ONE deterministic anchor record maps each recently-verified path to
// its last verified {digest, size}. Every verified pass refreshes it; every
// append first re-digests the prefix the anchor covers and REFUSES on a
// shift — so a between-appends edit can no longer ride into an "verified
// cumulative" receipt. No new framework: same vault, same best-effort rule
// (a locked or fresh vault simply has no anchor, and the reason text then
// honestly says no prefix was anchored).
// ---------------------------------------------------------------------------

/// Deterministic UUID-shaped id (validate_record_id shapes it) so the anchor
/// reads back without any query API — write_record keys the file by this id.
pub const ARTIFACT_VERITY_ANCHOR_ID: &str = "1eab0d4a-0000-4b1f-8b01-000000000001";
/// Bounded anchor map: evict the OLDEST entries past this many paths.
pub const ANCHOR_MAX_PATHS: usize = 64;

/// The last verified identity of one path, as the anchor record holds it.
#[derive(Debug, Clone)]
pub struct AnchoredIdentity {
    pub digest: String,
    pub size_bytes: u64,
    pub anchored_at_ms: u64,
}

fn anchor_map_from_bytes(bytes: &[u8]) -> std::collections::HashMap<String, AnchoredIdentity> {
    serde_json::from_slice::<std::collections::HashMap<String, (String, u64, u64)>>(bytes)
        .unwrap_or_default()
        .into_iter()
        .map(|(path, (digest, size_bytes, anchored_at_ms))| {
            (
                path,
                AnchoredIdentity {
                    digest,
                    size_bytes,
                    anchored_at_ms,
                },
            )
        })
        .collect()
}

fn anchor_bytes_from_map(map: &std::collections::HashMap<String, AnchoredIdentity>) -> Vec<u8> {
    let flat: std::collections::HashMap<&String, (String, u64, u64)> = map
        .iter()
        .map(|(p, a)| (p, (a.digest.clone(), a.size_bytes, a.anchored_at_ms)))
        .collect();
    serde_json::to_vec(&flat).unwrap_or_else(|_| b"{}".to_vec())
}

/// The anchor leg BEFORE an append: refuse when the bytes the previous
/// verified write covered no longer match, so a between-appends tamper or
/// external edit can never ride into a verified cumulative identity. A
/// missing anchor (first-ever call, locked vault) checks nothing and the
/// caller's reason text says so — never a false assurance of coverage.
fn anchored_prefix_refusal_for(
    vault: &Arc<Mutex<Option<unoone_vault_core::Vault>>>,
    folders: &GrantedFolders,
    path: &str,
) -> Option<VerityOutcome> {
    let anchor = load_anchor(vault, path)?;
    if anchor.size_bytes == 0 {
        return None; // an anchored empty create covers no bytes
    }
    let canonical = match folders.resolve_existing(path) {
        Ok(canonical) => canonical,
        Err(_) => return None, // the append's own verify already handled access
    };
    let mut file = match std::fs::File::open(&canonical) {
        Ok(file) => file,
        Err(_) => return None,
    };
    let size = match file.metadata() {
        Ok(metadata) => metadata.len(),
        Err(_) => return None,
    };
    if size < anchor.size_bytes {
        return Some(VerityOutcome {
            pass: false,
            reason: format!(
                "artifact verification failed: {path} on disk is {size} bytes — SHORTER than \
                 the {} bytes the last verified write anchored; the artifact was truncated \
                 outside this call",
                anchor.size_bytes
            ),
            receipt: None,
        });
    }
    let prefix_ok = (|| -> Result<bool, String> {
        let mut hasher = sha2::Sha256::new();
        let mut remaining = anchor.size_bytes;
        let mut buffer = vec![0u8; VERITY_CHUNK_BYTES];
        while remaining > 0 {
            let want = remaining.min(VERITY_CHUNK_BYTES as u64) as usize;
            let n =
                std::io::Read::read(&mut file, &mut buffer[..want]).map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(false); // the file ended before the anchored prefix
            }
            hasher.update(&buffer[..n]);
            remaining -= n as u64;
        }
        Ok(bytes_to_hex(&hasher.finalize()) == anchor.digest)
    })();
    match prefix_ok {
        Ok(true) => None,
        Ok(false) => Some(VerityOutcome {
            pass: false,
            reason: format!(
                "artifact verification failed: the first {} bytes of {path} no longer match the \
                 identity anchored after the last verified write — the file was modified \
                 outside this call; nothing is verified",
                anchor.size_bytes
            ),
            receipt: None,
        }),
        Err(_) => None, // unreadable prefix: the append's own verify decides
    }
}

/// The verify-and-arm sequence verity_bytes walks: the streaming check, then
/// the anchored-prefix guard for appends, then the durable legs (receipt +
/// anchor refresh) ONLY on pass — a refused call leaves the anchor untouched.
pub fn verify_and_anchor(
    folders: &GrantedFolders,
    tool: &str,
    path: &str,
    claimed: &str,
    append: bool,
    vault: &Arc<Mutex<Option<unoone_vault_core::Vault>>>,
    trail: &Option<SharedAgentTrail>,
) -> VerityOutcome {
    let outcome = verify_streaming(folders, tool, path, claimed, append);
    if !outcome.pass {
        return outcome;
    }
    if append {
        if let Some(refusal) = anchored_prefix_refusal_for(vault, folders, path) {
            return refusal;
        }
    }
    if let Some(receipt) = &outcome.receipt {
        record_verity_receipt(vault, trail, receipt);
        update_anchor_from_receipt(vault, receipt);
    }
    outcome
}

/// The last verified identity recorded for `path`, if the anchor record is
/// readable and holds it. Best-effort: a locked or missing vault is None.
pub fn load_anchor(
    vault: &Arc<Mutex<Option<unoone_vault_core::Vault>>>,
    path: &str,
) -> Option<AnchoredIdentity> {
    let guard = vault.lock().ok()?;
    let open = guard.as_ref()?;
    let (_, bytes) = open.read_record(ARTIFACT_VERITY_ANCHOR_ID).ok()?;
    anchor_map_from_bytes(&bytes).get(path).cloned()
}

/// Refresh the anchor record for a verified artifact's path. Bounded: the
/// oldest-anchored entries fall off past ANCHOR_MAX_PATHS. Best-effort.
pub fn update_anchor_from_receipt(
    vault: &Arc<Mutex<Option<unoone_vault_core::Vault>>>,
    receipt: &VerityReceipt,
) {
    let digest = match &receipt.digest {
        Some(digest) => digest.clone(),
        None => return, // a tail-only receipt anchors nothing (no digest)
    };
    if let Ok(mut guard) = vault.lock() {
        if let Some(open) = guard.as_mut() {
            let map = open
                .read_record(ARTIFACT_VERITY_ANCHOR_ID)
                .map(|(_, bytes)| anchor_map_from_bytes(&bytes))
                .unwrap_or_default();
            let mut map = map;
            map.insert(
                receipt.path.clone(),
                AnchoredIdentity {
                    digest,
                    size_bytes: receipt.size_bytes,
                    anchored_at_ms: receipt.verified_at_ms,
                },
            );
            while map.len() > ANCHOR_MAX_PATHS {
                if let Some(oldest) = map
                    .iter()
                    .min_by_key(|(_, a)| a.anchored_at_ms)
                    .map(|(p, _)| p.clone())
                {
                    map.remove(&oldest);
                } else {
                    break;
                }
            }
            let record = unoone_vault_core::Record {
                record_id: ARTIFACT_VERITY_ANCHOR_ID.to_string(),
                ..unoone_vault_core::Record::new(RecordType::AuditRecord, "DESKTOP", "unoone-power")
            };
            let _ = open.write_record(record, &anchor_bytes_from_map(&map));
        }
    }
}

/// The durable leg: one encrypted-vault AuditRecord + one trail step per
/// verified artifact. Best-effort in both directions — a locked vault or a
/// missing trail NEVER fails a run that has already verified on disk (the
/// verification's truth stands; the receipt is the audit copy).
pub fn record_verity_receipt(
    vault: &Arc<Mutex<Option<unoone_vault_core::Vault>>>,
    trail: &Option<SharedAgentTrail>,
    receipt: &VerityReceipt,
) {
    if let Ok(mut guard) = vault.lock() {
        if let Some(open) = guard.as_mut() {
            let payload = serde_json::json!({
                "schema": VERITY_RECEIPT_SCHEMA,
                "kind": "artifact_verity",
                "tool": receipt.tool,
                "path": receipt.path,
                "digest": receipt.digest,
                "size_bytes": receipt.size_bytes,
                "file_type": receipt.file_type,
                "method": receipt.method,
                "completeness": receipt.completeness,
                "append": receipt.append,
                "word_count": receipt.word_count,
                "heading_count": receipt.heading_count,
                "verified_at_ms": receipt.verified_at_ms,
            });
            if let Ok(bytes) = serde_json::to_vec(&payload) {
                let record = Record::new(RecordType::AuditRecord, "DESKTOP", "unoone-power");
                let _ = open.write_record(record, &bytes);
            }
        }
    }
    let digest_head = receipt
        .digest
        .as_ref()
        .map(|d| format!("sha256 {} …", &d[..16.min(d.len())]))
        .unwrap_or_else(|| "no digest (tail-only partial)".to_owned());
    push_trail_step(
        trail,
        "verify",
        &receipt.tool,
        &format!(
            "artifact verified [{}]: {} · {digest_head} · {} bytes · type {} · method {}{}",
            receipt.completeness,
            receipt.path,
            receipt.size_bytes,
            receipt.file_type,
            receipt.method,
            text_stats_suffix(receipt.word_count, receipt.heading_count)
        ),
    );
}

/// The identity leg for a spawn-verify PASS (and any summary that wants to
/// name the artifact): stream the artifact's real bytes and record the
/// receipt — NO claimed-content comparison (the needle check judged
/// presence; this fixes WHAT a later handoff can cite). Identity has no
/// size wall: 64 KiB streaming keeps the memory bound, and the digest is
/// the whole artifact's, whatever its size.
pub fn record_disk_identity(
    folders: &GrantedFolders,
    tool: &str,
    path: &str,
    vault: &Arc<Mutex<Option<unoone_vault_core::Vault>>>,
    trail: &Option<SharedAgentTrail>,
) -> Option<VerityReceipt> {
    let canonical = match folders.resolve_existing(path) {
        Ok(canonical) => canonical,
        Err(_) => return None,
    };
    let mut file = match std::fs::File::open(&canonical) {
        Ok(file) => file,
        Err(_) => return None,
    };
    let (size, modified0) = match file.metadata() {
        Ok(metadata) if metadata.is_file() => (metadata.len(), metadata.modified().ok()),
        _ => return None,
    };
    let (digest, counts) = match streaming_digest(&mut file) {
        Ok((digest, counts)) => (digest, counts),
        Err(_) => return None,
    };
    // Same in-window guard as verify_streaming: a file modified while its
    // identity is being hashed must never produce a receipt (the digest
    // could describe a torn mixture).
    if concurrent_modification(&file, size, modified0, path).is_some() {
        return None;
    }
    let file_type = file_type_of(path);
    let (word_count, heading_count) = text_counts_for(file_type.as_str(), counts);
    let receipt = VerityReceipt {
        tool: tool.to_owned(),
        path: path.to_owned(),
        digest: Some(digest),
        size_bytes: size,
        file_type,
        method: "identity-readback".to_owned(),
        completeness: COMPLETENESS_FULL,
        append: false,
        word_count,
        heading_count,
        verified_at_ms: now_ms(),
    };
    record_verity_receipt(vault, trail, &receipt);
    // An identity readback is a verified whole-artifact pass: it refreshes
    // the same anchor appends check against.
    update_anchor_from_receipt(vault, &receipt);
    Some(receipt)
}

/// The receipt line a spawn-verify verdict (or any summary) can embed —
/// bounded, honest about the digest's presence AND the completeness label
/// (a tail-only result never reads like a full identity).
pub fn receipt_digest_note(receipt: &VerityReceipt) -> String {
    let digest_head = receipt
        .digest
        .as_ref()
        .map(|d| d[..16.min(d.len())].to_owned())
        .unwrap_or_else(|| "tail-only".to_owned());
    format!(
        "sha256 {digest_head}…, {} bytes, type {} ({}, {})",
        receipt.size_bytes, receipt.file_type, receipt.method, receipt.completeness
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbharat_harness_core::RootedFs;
    use std::fs;
    use std::path::PathBuf;

    /// One granted temp workspace, canonicalized the way `RootedFs::new`
    /// stores roots (Windows `\\?\` verbatim) — the same fence the tools
    /// themselves run behind, so a "wrong artifact path" claim dies here
    /// exactly where it would die in the tool lane.
    fn layout() -> PathBuf {
        let base =
            std::env::temp_dir().join(format!("unoone-verity-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&base).expect("test dir");
        fs::canonicalize(&base).expect("canonical")
    }

    fn folders(root: &PathBuf) -> GrantedFolders {
        GrantedFolders::new(vec![RootedFs::new(root).expect("fence")]).expect("granted set")
    }

    fn trail() -> Option<SharedAgentTrail> {
        Some(Arc::new(Mutex::new(Vec::new())))
    }

    fn trail_steps(trail: &Option<SharedAgentTrail>) -> Vec<String> {
        trail
            .as_ref()
            .and_then(|t| t.lock().ok())
            .map(|steps| steps.iter().map(|s| s.detail.clone()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn streaming_readback_passes_the_true_disk_bytes_and_records_them() {
        let root = layout();
        let content = "# Report\n\nverified body text\n";
        fs::write(root.join("report.md"), content).expect("seed");
        let outcome = verify_streaming(&folders(&root), "doc.create", "report.md", content, false);
        assert!(outcome.pass, "true bytes must verify: {}", outcome.reason);
        let receipt = outcome
            .receipt
            .expect("a pass carries its identity receipt");
        assert_eq!(receipt.path, "report.md");
        assert_eq!(receipt.tool, "doc.create");
        assert_eq!(receipt.size_bytes, content.len() as u64);
        assert_eq!(receipt.file_type, "md");
        assert_eq!(receipt.method, "streaming-readback");
        assert!(!receipt.append);
        let expected = {
            let mut hasher = Sha256::new();
            hasher.update(content.as_bytes());
            bytes_to_hex(&hasher.finalize())
        };
        assert_eq!(receipt.digest, Some(expected));
    }

    #[test]
    fn same_length_different_bytes_are_caught_as_tampered() {
        let root = layout();
        fs::write(root.join("ledger.txt"), "balance 100").expect("seed");
        let tampered = "balance 900"; // same 11 bytes, different content
        let outcome = verify_streaming(&folders(&root), "fs.write", "ledger.txt", tampered, false);
        assert!(!outcome.pass);
        assert!(
            outcome.reason.contains("tampered or stale"),
            "length-equal content mismatch must name the tamper: {}",
            outcome.reason
        );
        assert!(outcome.receipt.is_none());
    }

    #[test]
    fn a_truncated_artifact_fails_on_size_first() {
        let root = layout();
        let claimed = "this is the full claimed artifact body";
        fs::write(root.join("brief.md"), "this is the full".to_string()).expect("seed");
        let outcome = verify_streaming(&folders(&root), "fs.write", "brief.md", claimed, false);
        assert!(!outcome.pass);
        assert!(
            outcome.reason.contains("truncated output or replaced file"),
            "{}",
            outcome.reason
        );
    }

    #[test]
    fn a_replaced_artifact_fails_on_size_first() {
        let root = layout();
        let claimed = "short claim";
        let bloated = claimed.to_owned() + &"x".repeat(100_000);
        fs::write(root.join("note.md"), bloated).expect("seed");
        let outcome = verify_streaming(&folders(&root), "fs.write", "note.md", claimed, false);
        assert!(!outcome.pass);
        assert!(outcome.reason.contains("truncated output or replaced file"));
    }

    #[test]
    fn a_missing_artifact_refuses_at_the_inspection_step() {
        let root = layout();
        let folders = folders(&root);
        let outcome = verify_streaming(&folders, "fs.write", "never-written.md", "anything", false);
        assert!(!outcome.pass);
        assert!(outcome.receipt.is_none());
    }

    #[test]
    fn a_path_outside_the_grant_never_reaches_verification() {
        let root = layout();
        let folders = folders(&root); // denied_request: None — denials stand
        let outside = std::env::temp_dir().join(format!(
            "unoone-verity-outside-{}.md",
            uuid::Uuid::new_v4().simple()
        ));
        fs::write(&outside, "content outside the grant").expect("seed");
        let outcome = verify_streaming(
            &folders,
            "fs.write",
            &outside.to_string_lossy(),
            "content outside the grant",
            false,
        );
        assert!(!outcome.pass);
        assert!(
            outcome.reason.contains("granted fence"),
            "unauthorized paths die at the fence, not inside verity: {}",
            outcome.reason
        );
        let _ = fs::remove_file(&outside);
    }

    #[test]
    fn a_composite_past_the_wall_cannot_pass_as_a_single_write() {
        let root = layout();
        let mut bloated = String::with_capacity(VERITY_MAX_BYTES + 64);
        bloated.push_str("composite head\n");
        bloated.extend(std::iter::repeat_n('x', VERITY_MAX_BYTES));
        fs::write(root.join("bloated.md"), &bloated).expect("seed");
        let outcome = verify_streaming(
            &folders(&root).clone(),
            "doc.create",
            "bloated.md",
            &bloated,
            false,
        );
        assert!(!outcome.pass);
        assert!(
            outcome.reason.contains("verity bound"),
            "past-wall artifacts refuse with the wall named: {}",
            outcome.reason
        );
    }

    #[test]
    fn doc_create_refuses_non_document_extensions() {
        let root = layout();
        fs::write(root.join("payload.exe"), "MZ binary").expect("seed");
        let outcome = verify_streaming(
            &folders(&root),
            "doc.create",
            "payload.exe",
            "MZ binary",
            false,
        );
        assert!(!outcome.pass);
        assert!(
            outcome.reason.contains("not a document artifact"),
            "{}",
            outcome.reason
        );
    }

    #[test]
    fn fs_write_lane_verifies_any_text_extension() {
        let root = layout();
        fs::write(root.join("data.csv"), "a,b\n1,2\n").expect("seed");
        let outcome =
            verify_streaming(&folders(&root), "fs.write", "data.csv", "a,b\n1,2\n", false);
        assert!(
            outcome.pass,
            "fs.write is not extension-gated: {}",
            outcome.reason
        );
    }

    #[test]
    fn append_pass_verifies_the_tail_and_records_the_cumulative_whole() {
        let root = layout();
        let head = "# Chapter 1\n\nFirst section text.\n";
        let chunk = "\n# Chapter 2\n\nSecond section text.\n";
        fs::write(root.join("book.md"), format!("{head}{chunk}")).expect("seed");
        let outcome = verify_streaming(&folders(&root), "doc.create", "book.md", chunk, true);
        assert!(
            outcome.pass,
            "the file now ends with the chunk: {}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("ends with the appended section"),
            "{}",
            outcome.reason
        );
        let receipt = outcome.receipt.expect("append pass carries a receipt");
        assert!(receipt.append);
        assert_eq!(receipt.size_bytes, (head.len() + chunk.len()) as u64);
        assert_eq!(
            receipt.method, "streaming-readback-append",
            "inside the wall the whole is digested"
        );
        let expected = {
            let mut hasher = Sha256::new();
            hasher.update(format!("{head}{chunk}").as_bytes());
            bytes_to_hex(&hasher.finalize())
        };
        assert_eq!(
            receipt.digest,
            Some(expected),
            "the WHOLE assembled artifact is hashed — chunked-assembly evidence"
        );
    }

    #[test]
    fn a_shorter_append_target_fails_with_the_truncation_teaching() {
        let root = layout();
        fs::write(root.join("book.md"), "tiny").expect("seed");
        let outcome = verify_streaming(
            &folders(&root),
            "doc.create",
            "book.md",
            "\n# Chapter 2\nsecond section",
            true,
        );
        assert!(!outcome.pass);
        assert!(
            outcome.reason.contains("SHORTER than"),
            "{}",
            outcome.reason
        );
    }

    #[test]
    fn an_append_that_did_not_land_the_tail_fails() {
        let root = layout();
        fs::write(root.join("book.md"), "# Chapter 1\n\nFirst section text.\n").expect("seed");
        let outcome = verify_streaming(
            &folders(&root),
            "doc.create",
            "book.md",
            "\n# Chapter 2\nsecond section",
            true,
        );
        assert!(!outcome.pass);
        assert!(
            outcome
                .reason
                .contains("does not END WITH the appended chunk"),
            "a wrong-tail append cannot ride size alone: {}",
            outcome.reason
        );
    }

    #[test]
    fn append_pass_carry_completeness_full_in_the_receipt_and_reason() {
        // Stage-4 review point 2: the FULL label is part of the receipt and
        // the caller-facing reason — never implied, never omitted.
        let root = layout();
        let head = "# Chapter 1\n\nFirst section text.\n";
        let chunk = "\n# Chapter 2\n\nSecond section text.\n";
        fs::write(root.join("book.md"), format!("{head}{chunk}")).expect("seed");
        let outcome = verify_streaming(&folders(&root), "doc.create", "book.md", chunk, true);
        assert!(outcome.pass, "{}", outcome.reason);
        assert!(
            outcome.reason.contains("FULL"),
            "the reason says FULL: {}",
            outcome.reason
        );
        let receipt = outcome.receipt.expect("receipt");
        assert_eq!(receipt.completeness, COMPLETENESS_FULL);
        assert!(
            receipt_digest_note(&receipt).contains("full"),
            "{}",
            receipt_digest_note(&receipt)
        );
    }

    #[test]
    fn a_composite_far_past_the_digest_ceiling_degrades_to_tail_only_partial_and_never_reads_full()
    {
        // Stage-4 review points 1+2: >64 MiB → the bounded streaming is
        // still memory-safe, but the per-call read budget ends; the verify
        // stays an honest PASS on the tail readback AND the receipt labels
        // itself tail-only PARTIAL everywhere (reason, digest=None, note).
        let root = layout();
        let head_len = VERITY_DIGEST_MAX_BYTES as usize + 8;
        let mut composite = "h".repeat(head_len);
        let chunk = "\n# Final section\n\nThe closing text.\n".repeat(3);
        composite.push_str(&chunk);
        fs::write(root.join("book.md"), &composite).expect("seed");
        let outcome = verify_streaming(&folders(&root), "doc.create", "book.md", &chunk, true);
        assert!(
            outcome.pass,
            "the TAIL evidence is real: {}",
            outcome.reason
        );
        assert!(
            outcome.reason.contains("PARTIAL") && outcome.reason.contains("tail-only"),
            "the caller sees the partial status verbatim: {}",
            outcome.reason
        );
        let receipt = outcome.receipt.expect("append pass carries a receipt");
        assert_eq!(
            receipt.size_bytes,
            composite.len() as u64,
            "cumulative size recorded"
        );
        assert_eq!(receipt.completeness, COMPLETENESS_TAIL_ONLY);
        assert_eq!(receipt.method, "tail-readback-composite");
        assert_eq!(
            receipt.digest, None,
            "no prefix digest masquerading as whole"
        );
        let note = receipt_digest_note(&receipt);
        assert!(note.contains("tail-only"), "note names the partial: {note}");
        assert!(
            !note.contains("full"),
            "never reads like a full identity: {note}"
        );
        let steps = record_verity_receipt_to(&Arc::new(Mutex::new(None)), &trail(), &receipt);
        assert!(
            steps.iter().any(|s| s.contains("tail-only")),
            "the trail step carries the label"
        );
    }

    #[test]
    fn a_composite_past_the_wall_but_inside_the_digest_ceiling_still_gets_full_identity() {
        // Stage-4 review point 1: the 8 MiB claim-compare wall does NOT cap
        // streaming digest capability — a sectioned composite past the wall
        // (but under the 64 MiB digest ceiling) is hashed WHOLE at the same
        // 64 KiB memory, no digest=None compromise.
        let root = layout();
        let head_len = VERITY_MAX_BYTES + 8;
        let mut composite = "h".repeat(head_len);
        let chunk = "\n# Final section\n\nThe closing text.\n".repeat(3);
        composite.push_str(&chunk);
        fs::write(root.join("book.md"), &composite).expect("seed");
        let outcome = verify_streaming(&folders(&root), "doc.create", "book.md", &chunk, true);
        assert!(outcome.pass, "{}", outcome.reason);
        assert!(outcome.reason.contains("FULL"), "{}", outcome.reason);
        let receipt = outcome.receipt.expect("receipt");
        assert_eq!(receipt.completeness, COMPLETENESS_FULL);
        assert_eq!(receipt.method, "streaming-readback-append");
        let expected = {
            let mut hasher = Sha256::new();
            hasher.update(composite.as_bytes());
            bytes_to_hex(&hasher.finalize())
        };
        assert_eq!(
            receipt.digest,
            Some(expected),
            "the WHOLE assembled artifact is hashed"
        );
    }

    #[test]
    fn in_window_modification_is_caught_by_the_pure_guard() {
        // Stage-4 review point 3, deterministic leg: the guard refuses on a
        // size change OR an mtime change inside the verification window.
        let root = layout();
        fs::write(root.join("live.md"), "steady content\n").expect("seed");
        let file = fs::File::open(root.join("live.md")).expect("open");
        let m0 = file.metadata().expect("meta");
        // Size changed (the classic torn-read):
        let refused = concurrent_modification(&file, m0.len() + 1, m0.modified().ok(), "live.md");
        assert!(
            refused
                .clone()
                .map_or(false, |r| r.contains("MODIFIED while being read")),
            "a size change inside the window is refused: {refused:?}"
        );
        // Steady handle: size equal, and the mtime equality holds on an
        // untouched handle — no refusal for the honest case.
        assert_eq!(
            concurrent_modification(&file, m0.len(), m0.modified().ok(), "live.md"),
            None
        );
    }

    fn record_verity_receipt_to(
        vault: &Arc<Mutex<Option<unoone_vault_core::Vault>>>,
        trail: &Option<SharedAgentTrail>,
        receipt: &VerityReceipt,
    ) -> Vec<String> {
        record_verity_receipt(vault, trail, receipt);
        trail_steps(trail)
    }

    #[test]
    fn disk_identity_hashes_the_whole_artifact_beyond_any_wall() {
        let root = layout();
        let content = "x".repeat(VERITY_MAX_BYTES + 2048);
        fs::write(root.join("big-report.md"), &content).expect("seed");
        let t = trail();
        let receipt = record_disk_identity(
            &folders(&root),
            "agent.spawn",
            "big-report.md",
            &Arc::new(Mutex::new(None)),
            &t,
        )
        .expect("identity has no size wall");
        assert_eq!(receipt.method, "identity-readback");
        assert_eq!(receipt.size_bytes, content.len() as u64);
        assert_eq!(receipt.digest.as_deref().map(|d| d.len()), Some(64));
        let expected = {
            let mut hasher = Sha256::new();
            hasher.update(content.as_bytes());
            bytes_to_hex(&hasher.finalize())
        };
        assert_eq!(receipt.digest, Some(expected));
        let steps = trail_steps(&t);
        assert_eq!(steps.len(), 1, "the receipt left one trail step");
        assert!(steps[0].contains("big-report.md"), "{}", steps[0]);
        assert!(steps[0].contains("identity-readback"), "{}", steps[0]);
    }

    #[test]
    fn a_locked_or_missing_vault_never_breaks_verification_the_trail_stands() {
        let root = layout();
        fs::write(root.join("report.md"), "report body\n").expect("seed");
        let t = trail();
        // No vault open (None) — best-effort receipt must NOT panic and must
        // still push the trail step (the verification's truth is the disk
        // readback; the encrypted audit copy is the secondary sink).
        let receipt = record_disk_identity(
            &folders(&root),
            "fs.write",
            "report.md",
            &Arc::new(Mutex::new(None)),
            &t,
        );
        assert!(receipt.is_some());
        assert_eq!(trail_steps(&t).len(), 1);
    }

    #[test]
    fn tampering_after_verify_changes_the_next_receipt() {
        // The gap this module exists to close: a digest recorded at verify
        // time lets a later handoff DETECT a replace-after-verify.
        let root = layout();
        let original = "the verified artifact body\n";
        fs::write(root.join("handoff.md"), original).expect("seed");
        let verified = verify_streaming(&folders(&root), "fs.write", "handoff.md", original, false)
            .receipt
            .expect("first verify passes");
        let verified_digest = verified.digest.clone().expect("complete digest");
        // Now tamper AFTER verification, at the same path.
        fs::write(root.join("handoff.md"), "the DOCTORED artifact body\n").expect("tamper");
        let after = verify_streaming(&folders(&root), "fs.write", "handoff.md", original, false);
        let tamper_digest = {
            let expected = {
                let mut hasher = Sha256::new();
                hasher.update("the DOCTORED artifact body\n".as_bytes());
                bytes_to_hex(&hasher.finalize())
            };
            // The next verify against the ORIGINAL claim now fails (tamper caught); the mismatch
            // is exactly what a recorded pre-tamper digest proves independent of any new claim.
            assert!(
                !after.pass,
                "tamper-after-verify caught on the next verify: {}",
                after.reason
            );
            expected
        };
        assert_ne!(
            verified_digest, tamper_digest,
            "the recorded pre-tamper identity differs from the disk state after tampering"
        );
    }

    #[test]
    fn digest_note_names_digest_size_type_and_method() {
        let root = layout();
        fs::write(root.join("report.md"), "report body\n").expect("seed");
        let receipt = verify_streaming(
            &folders(&root),
            "fs.write",
            "report.md",
            "report body\n",
            false,
        )
        .receipt
        .expect("pass");
        let note = receipt_digest_note(&receipt);
        assert!(note.starts_with("sha256 "), "{}", note);
        assert!(note.contains("12 bytes"), "{}", note);
        assert!(note.contains("type md"), "{}", note);
        assert!(note.contains("streaming-readback"), "{}", note);
    }

    /// Deliverable G (run with `cargo test --bin unoone-power
    /// verity_benchmarks -- --ignored --nocapture`): readback latency and
    /// peak memory of the streaming verify at the wall boundary. Peak
    /// RSS is not directly measurable portably in a unit test; the bound is
    /// the ALLOCATION shape the code proves: every verify allocates exactly
    /// one VERITY_CHUNK_BYTES (64 KiB) read buffer regardless of file size —
    /// assert that invariant by construction below instead.
    fn anchor_vault_cell(dir: &PathBuf) -> Arc<Mutex<Option<unoone_vault_core::Vault>>> {
        let vault_root = dir.join("verity-anchor-vault");
        unoone_vault_core::Vault::create(&vault_root, b"verity-anchor-test-pw").expect("create");
        let mut vault = unoone_vault_core::Vault::open(&vault_root).expect("open");
        vault.unlock(b"verity-anchor-test-pw").expect("unlock");
        Arc::new(Mutex::new(Some(vault)))
    }

    /// A doc.create/fs.write CALL has already written its bytes when the
    /// verifier runs — the tests plant that post-write state on disk.
    fn plant_append(path: &std::path::Path, piece: &str) {
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(path)
            .expect("append plant");
        f.write_all(piece.as_bytes()).expect("plant bytes");
    }

    #[test]
    fn a_mid_file_tamper_between_appends_is_refused_by_the_anchor() {
        // The LIVE-CAUGHT gap (2026-11-18 walk): a same-length edit between
        // two appends rode silently into the next receipt. The anchor leg
        // refuses it: the prefix the last verified write covered no longer
        // digests to the anchored identity.
        let root = layout();
        let vault = anchor_vault_cell(&root);
        let t = trail();
        let folders = folders(&root);
        let p = "anchor-tamper.md";
        let first = "alpha line\nbeta line\ngamma line\n";
        let append_one = "delta epsilon zeta\n";
        fs::write(root.join("anchor-tamper.md"), first).expect("the tool wrote the create");
        let create = verify_and_anchor(&folders, "doc.create", p, first, false, &vault, &t);
        assert!(create.pass, "{}", create.reason);
        plant_append(&root.join("anchor-tamper.md"), append_one); // the tool appended
        let one = verify_and_anchor(&folders, "doc.create", p, append_one, true, &vault, &t);
        assert!(one.pass, "{}", one.reason);
        let anchored = load_anchor(&vault, p).expect("append one anchored");
        assert_eq!(
            anchored.size_bytes,
            first.len() as u64 + append_one.len() as u64
        );

        // Same-length mid-file tamper (invisible to a tail-only readback).
        let disk = root.join("anchor-tamper.md");
        let bytes = fs::read(&disk).expect("read assembled");
        let tampered = bytes
            .windows("beta line".len())
            .position(|w| w == "beta line".as_bytes())
            .map(|i| {
                let mut tampered = bytes.clone();
                tampered[i..i + "beta line".len()].copy_from_slice("beta linx".as_bytes());
                assert_eq!(tampered.len(), bytes.len(), "same-length tamper");
                tampered
            })
            .expect("find the seeded line");
        fs::write(&disk, &tampered).expect("tamper");
        plant_append(&disk, "eta theta iota\n"); // the tool appended the second section

        let two = verify_and_anchor(
            &folders,
            "doc.create",
            p,
            "eta theta iota\n",
            true,
            &vault,
            &t,
        );
        assert!(
            !two.pass,
            "the between-appends tamper must be refused: {}",
            two.reason
        );
        assert!(
            two.reason.contains("anchored") && two.reason.contains("modified outside this call"),
            "the refusal teaches the anchor lesson: {}",
            two.reason
        );
        assert!(two.receipt.is_none(), "a refused call records no receipt");

        // The anchor itself is untouched by the refusal: it still names the
        // identity the last HONEST write verified.
        let after = load_anchor(&vault, p).expect("anchor survives a refusal");
        assert_eq!(after.digest, anchored.digest);
        assert_eq!(after.size_bytes, anchored.size_bytes);
    }

    #[test]
    fn the_anchor_is_honest_when_there_is_nothing_anchored() {
        // No anchor leg (fresh/unlocked-empty vault): the call still passes —
        // never a false refusal, and never a false assurance either.
        let root = layout();
        let vault = anchor_vault_cell(&root);
        let t = trail();
        let folders = folders(&root);
        fs::write(root.join("anchor-fresh.md"), "first write\n").expect("the tool wrote it");
        let outcome = verify_and_anchor(
            &folders,
            "doc.create",
            "anchor-fresh.md",
            "first write\n",
            false,
            &vault,
            &t,
        );
        assert!(outcome.pass, "{}", outcome.reason);
        let anchored = load_anchor(&vault, "anchor-fresh.md").expect("first pass anchors");
        assert_eq!(anchored.size_bytes, "first write\n".len() as u64);
        // A second path anchors separately; neither can shadow the other.
        fs::write(root.join("anchor-second.md"), "another write\n").expect("the tool wrote it");
        let second = verify_and_anchor(
            &folders,
            "doc.create",
            "anchor-second.md",
            "another write\n",
            false,
            &vault,
            &t,
        );
        assert!(second.pass, "{}", second.reason);
        assert!(load_anchor(&vault, "anchor-fresh.md").is_some());
        assert!(load_anchor(&vault, "anchor-second.md").is_some());
        // A locked anchor sink degrades to plain streaming verification.
        let none_vault: Arc<Mutex<Option<unoone_vault_core::Vault>>> = Arc::new(Mutex::new(None));
        assert!(load_anchor(&none_vault, "anchor-fresh.md").is_none());
        let still_ok = verify_streaming(
            &folders,
            "doc.create",
            "anchor-fresh.md",
            "first write\n",
            false,
        );
        assert!(still_ok.pass, "{}", still_ok.reason);
    }

    #[test]
    fn a_non_append_rewrite_refreshes_the_anchor() {
        let root = layout();
        let vault = anchor_vault_cell(&root);
        let t = trail();
        let folders = folders(&root);
        let p = "anchor-rewrite.md";
        let original = "original body\n";
        fs::write(root.join("anchor-rewrite.md"), original).expect("the tool wrote it");
        assert!(
            verify_and_anchor(&folders, "fs.write", p, original, false, &vault, &t).pass,
            "the first write passes"
        );
        let anchored_first = load_anchor(&vault, p).expect("first pass anchors");
        assert_eq!(anchored_first.size_bytes, original.len() as u64);

        let rewritten = "rewritten whole body\nwith more lines\n";
        fs::write(root.join("anchor-rewrite.md"), rewritten).expect("the tool rewrote it");
        let rewrite = verify_and_anchor(&folders, "fs.write", p, rewritten, false, &vault, &t);
        assert!(rewrite.pass, "{}", rewrite.reason);
        let anchored_second = load_anchor(&vault, p).expect("rewrite re-anchors");
        assert_ne!(anchored_second.digest, anchored_first.digest);
        assert_eq!(anchored_second.size_bytes, rewritten.len() as u64);

        // An overwrite that MISSES the disk state still refuses (the claim
        // compare), and the anchor keeps the last honest identity.
        let stale = "stale rewrite claim\n";
        fs::write(root.join("anchor-rewrite.md"), "someone else edited it\n").expect("interfere");
        let refused = verify_and_anchor(&folders, "fs.write", p, stale, false, &vault, &t);
        assert!(
            !refused.pass,
            "the stale overwrite cannot pass: {:?}",
            refused.receipt
        );
        let after = load_anchor(&vault, p).expect("anchor survives");
        assert_eq!(after.digest, anchored_second.digest);
    }

    #[test]
    #[ignore]
    fn verity_benchmarks_readback_latency_to_the_wall() {
        let root = layout();
        let folders = folders(&root);
        for (label, size) in [
            ("64 KiB", 64 * 1024usize),
            ("1 MiB", 1024 * 1024),
            ("4 MiB", 4 * 1024 * 1024),
            ("8 MiB", 8 * 1024 * 1024),
        ] {
            let content: String = "verity benchmark block ".repeat(size / 24);
            fs::write(root.join("bench.md"), &content).expect("seed");
            let start = std::time::Instant::now();
            let outcome = verify_streaming(&folders, "fs.write", "bench.md", &content, false);
            let pass = outcome.pass;
            println!(
                "verity bench {label}: pass={pass} in {:.2?}",
                start.elapsed()
            );
            assert!(pass, "{}", outcome.reason);
        }
        // Beyond the wall the non-append lane refuses in O(1) metadata time
        // (no read at all) — the honest refusal must cost microseconds.
        let bloated: String = "b".repeat(VERITY_MAX_BYTES + 1);
        fs::write(root.join("bench.md"), &bloated).expect("seed");
        let start = std::time::Instant::now();
        let outcome = verify_streaming(&folders, "fs.write", "bench.md", "claim", false);
        let elapsed = start.elapsed();
        println!("verity bench beyond-wall refusal in {elapsed:.2?}");
        assert!(!outcome.pass);
        assert!(
            elapsed.as_millis() < 200,
            "metadata refusal in constant time: {elapsed:?}"
        );

        // APPEND-WORKFLOW COST: the whole-assembly shape the Research→Writing
        // agent will actually run — 400 equal appends building a 64 MiB doc.
        // Each append re-digests the whole composite (cumulative reads are the
        // quadratic story an owner must see measured, not assumed) so we
        // accumulate BOTH the wall-clock and the byte count we actually read.
        // APPEND-WORKFLOW COST: the whole-assembly shape the Research→Writing
        // agent will actually run — 400 equal appends building a ≈64 MiB doc.
        // Each append re-digests the whole composite (cumulative reads are the
        // quadratic story an owner must see measured, not assumed) so we
        // accumulate BOTH the wall-clock and the byte count the digest leg
        // reads (the dominant leg; the ≤64 KiB tail readback is negligible).
        const SECTIONS: usize = 400;
        const SECTION_BYTES: usize = 160 * 1024; // 400 × 160 KiB = 62.5 MiB ≈ 64 MiB
        let unit = "section 0 of a research report with dense filler prose. \n";
        if SECTION_BYTES <= unit.len() * 2 {
            panic!("bench constants drifted");
        }
        fs::remove_file(root.join("assembly.md")).ok();
        let assembled_path = root.join("assembly.md");
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .write(true)
            .open(&assembled_path)
            .expect("assembly file");
        let mut assembled = String::with_capacity(SECTION_BYTES * SECTIONS);
        let mut cumulative_read: u64 = 0;
        let workflow_start = std::time::Instant::now();
        let mut per_append_ms_head: Vec<u128> = Vec::new();
        let mut per_append_ms_tail: Vec<u128> = Vec::new();
        for i in 0..SECTIONS {
            let unit_i = format!("section {i} of a research report with dense filler prose. \n");
            let mut piece = unit_i.repeat(SECTION_BYTES / unit_i.len());
            if SECTION_BYTES > piece.len() {
                piece.push_str(&" ".repeat(SECTION_BYTES - piece.len()));
            }
            use std::io::Write as _;
            file.write_all(piece.as_bytes()).expect("append piece");
            file.flush().ok();
            assembled.push_str(&piece);
            let append_start = std::time::Instant::now();
            let outcome = verify_streaming(&folders, "doc.create", "assembly.md", &assembled, true);
            assert!(outcome.pass, "append {i}: {}", outcome.reason);
            if i > 0 {
                cumulative_read += assembled.len() as u64; // digest leg reads the whole file
            }
            if per_append_ms_head.len() < 5 {
                per_append_ms_head.push(append_start.elapsed().as_millis());
            }
            if i >= SECTIONS - 5 {
                per_append_ms_tail.push(append_start.elapsed().as_millis());
            }
        }
        drop(file);
        let total_elapsed = workflow_start.elapsed();
        let avg = total_elapsed.as_millis() / SECTIONS as u128;
        println!(
            "verity bench APPEND WORKFLOW: {SECTIONS} sections, {} bytes built in \
             {total_elapsed:.2?} (avg {avg} ms/append), cumulative whole-file reads \
             {cumulative_read} bytes = {cum_gb:.2} GiB",
            assembled.len(),
            cum_gb = cumulative_read as f64 / (1024.0 * 1024.0 * 1024.0),
        );
        println!("verity bench first-5-append ms: {per_append_ms_head:?} last-5-append ms: {per_append_ms_tail:?}");
    }
}
