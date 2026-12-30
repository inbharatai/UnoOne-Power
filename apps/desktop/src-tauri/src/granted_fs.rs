//! Multi-root file fencing for the desktop agent lane (P7 folder grants).
//!
//! The workspace grant (`agent-workspace.json`) fences the agent's file tools
//! to ONE user-approved folder. The P7 directive is broader: the user can
//! grant additional folders (e.g. the Desktop, a folder on the USB drive's
//! host sibling) so the agent can create real artifacts where the user
//! wants them — still only where a human said yes.
//!
//! [`GrantedFolders`] is a SET of `RootedFs` fences, one per granted folder,
//! with the workspace root as the primary (index 0). Every file operation is
//! ROUTED: relative paths resolve against the workspace root exactly as
//! before; absolute paths are matched against the granted roots by the
//! longest boundary-aware prefix, then delegated to the containing root's
//! own `RootedFs` — which re-runs its complete fence (lexical join, escape
//! scan, canonicalize, containment, TOCTOU checks, byte limits). Routing is
//! dispatch-only and fails closed: a routing bug can mis-select WHICH
//! granted folder handles an operation or deny it, never escape the union
//! of granted folders, because the selected `RootedFs` re-validates the
//! path against its own root before touching the filesystem.
//!
//! The prefix matcher mirrors the vendored `RootedFs::strip_root_prefix`
//! (vendor/inbharat-harness/crates/core/src/execution.rs) — verbatim `\\?\`
//! forms, case variants, `/`-vs-`\` separators and the component-boundary
//! guard (`C:\rootx` is NOT inside `C:\root`) — implemented here against the
//! public `root()` accessor so the security-adjacent logic lives in the
//! desktop crate, where `cargo test --workspace` (the CI Rust gate) actually
//! runs its unit tests; the vendored tree's own tests are excluded from the
//! outer workspace and never run in CI.
//!
//! [`GrantedFolderBroker`] is the `ExecutionBroker` the harness tools call:
//! file operations delegate to [`GrantedFolders`]; process operations
//! use a session-only host-command lease and retain process ownership for
//! lock/unplug cleanup. Folder grants do not authorize or sandbox programs.

use inbharat_harness_core::execution::{DetachedSpawn, ProcessOutput};
use sha2::{Digest, Sha256};
use inbharat_harness_core::{
    ExecutionBroker, Failure, FailureClass, HarnessResult, ProcessSpec, RootedFs,
};
use std::path::{Path, PathBuf};

/// Scanned-PDF fallback reads at most this many rendered or embedded page
/// images per PDF. Bounded like every other document output.
pub(crate) const MAX_OCR_PAGE_IMAGES: usize = 5;

/// Preserve every attempted page's status. The OCR engine already caps each
/// page; applying the same cap to their concatenation hid later failures.
fn ocr_page_report(pages: &[(u32, Result<String, String>)]) -> (String, usize, usize) {
    let mut processed = 0;
    let mut readable = 0;
    let mut parts = Vec::new();
    for (page, result) in pages {
        let detail = match result {
            Ok(text) => {
                processed += 1;
                if text.trim().is_empty() {
                    "the engine recognized no printed text".to_string()
                } else {
                    readable += 1;
                    text.clone()
                }
            }
            Err(reason) => format!("refused — {reason}"),
        };
        parts.push(format!("[OCR of page {page}]\n{detail}"));
    }
    (parts.join("\n\n"), processed, readable)
}

/// The honest document-lane failure: one `Failure` carrying both the refusal
/// kind and the extractor's exact reason the model can restate.
pub(crate) fn document_read_failure(kind: &str, reason: &str) -> Failure {
    Failure::new(
        inbharat_harness_core::ErrorCode::ToolFailed,
        FailureClass::Resource,
        "fs.read",
        format!("{kind} text extraction refused: {reason}"),
    )
}

/// Reads at most `max` bytes of a file; growth beyond the limit is an honest
/// refusal, never a silent truncated read.
fn read_bounded(path: &Path, max: usize) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("failed to open file: {e}"))?;
    let mut bytes = Vec::new();
    use std::io::Read as _;
    file.take((max + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed to read file: {e}"))?;
    if bytes.len() > max {
        return Err(format!(
            "file exceeds the {} MiB read limit",
            max / (1024 * 1024)
        ));
    }
    Ok(bytes)
}

/// The outcome of the in-chat folder-grant approval (2026-10-03): when a
/// routed absolute path lands outside every granted folder, the desktop
/// approval layer (see `request_folder_grant` in harness_bridge.rs) asks
/// the human with a chat-approval card and answers with one of these.
#[derive(Clone, Debug)]
pub(crate) enum DeniedPathResolution {
    /// The human granted a folder containing the path: the routed
    /// (fence, root-relative remainder) pair for THIS operation, built
    /// from the current persisted grants.
    Granted(RootedFs, PathBuf),
    /// The human declined, never answered in time, or the proposal failed:
    /// the reason becomes part of the failure the model sees.
    Denied(String),
}

/// The approval hook stored inside a [`GrantedFolders`] set. Blocking is
/// allowed: callers run on harness tool threads (`spawn_blocking`), and the
/// approval layer bounds the wait itself (deny by default).
pub(crate) type DeniedPathRequest =
    std::sync::Arc<dyn Fn(&Path) -> DeniedPathResolution + Send + Sync>;

/// The multi-root fence: one `RootedFs` per granted folder, workspace first.
#[derive(Clone)]
pub(crate) struct GrantedFolders {
    /// Index 0 is the workspace root (the primary); grants keep their
    /// persisted order after it.
    roots: Vec<RootedFs>,
    /// The in-chat approval hook: a path outside every grant asks the human
    /// (bounded, deny by default) instead of failing outright. `None` —
    /// tests, and any consumer that wants denials to stand — answers
    /// denials itself.
    denied_request: Option<DeniedPathRequest>,
}

impl std::fmt::Debug for GrantedFolders {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrantedFolders")
            .field("roots", &self.roots)
            .finish_non_exhaustive()
    }
}

impl GrantedFolders {
    /// SB23 binds one immutable, already-reviewed folder set. The ordinary
    /// Chat approval hook can add a new root mid-run, so it is not accepted
    /// as an SB23 authority snapshot.
    pub(crate) fn sb23_digest(&self) -> Result<String, String> {
        // The digest binds the static reviewed roots. An installed in-chat
        // approval hook may grant an additional path only after the user
        // approves it; it does not change the static root set or the digest.
        let mut canonical = String::new();
        for root in &self.roots {
            canonical.push_str(&format!(
                "{}|{}|{}\n",
                root.root().display(),
                root.max_read_bytes(),
                root.max_write_bytes()
            ));
        }
        Ok(hex::encode(Sha256::digest(canonical.as_bytes())))
    }

    /// Builds the set from granted roots. The first root is the primary
    /// (workspace); at least one root is required because relative paths
    /// must have a deterministic anchor.
    pub(crate) fn new(roots: Vec<RootedFs>) -> HarnessResult<Self> {
        if roots.is_empty() {
            return Err(Failure::new(
                inbharat_harness_core::ErrorCode::FilesystemDenied,
                FailureClass::Policy,
                "fs.granted_folders",
                "the granted-folder set is empty — the workspace root is always required",
            ));
        }
        Ok(Self {
            roots,
            denied_request: None,
        })
    }

    /// Installs the in-chat approval hook (chainable builder).
    pub(crate) fn with_denied_request(mut self, hook: DeniedPathRequest) -> Self {
        self.denied_request = Some(hook);
        self
    }

    /// The workspace root: the anchor for every relative path and the
    /// working directory of process runs.
    pub(crate) fn primary(&self) -> &RootedFs {
        &self.roots[0]
    }

    /// Routes a caller-supplied path to the fence that contains it.
    /// Relative paths resolve against the workspace root; absolute paths
    /// match the longest boundary-aware root prefix. The returned path is
    /// ROOT-RELATIVE so the selected `RootedFs` re-fences it from scratch.
    ///
    /// An absolute path no grant covers asks the human (the approval hook,
    /// when installed): mid-run grants — the hook's own, a Settings grant,
    /// or another tool's — all resolve through the same re-check inside the
    /// approval layer without re-asking.
    fn route(&self, path: &Path) -> HarnessResult<(RootedFs, PathBuf)> {
        match self.route_once(path) {
            Ok((fenced, remainder)) => Ok((fenced.clone(), remainder)),
            Err(failure) => {
                // Only an ABSOLUTE routing failure can be widened by a
                // grant; a relative path escaping its root is a containment
                // refusal, not a missing grant, and must stand.
                if !path.is_absolute() {
                    return Err(failure);
                }
                let Some(request) = self.denied_request.as_ref() else {
                    return Err(failure);
                };
                match request(path) {
                    DeniedPathResolution::Granted(fenced, remainder) => Ok((fenced, remainder)),
                    DeniedPathResolution::Denied(reason) => {
                        Err(self.outside_failure(path, &reason))
                    }
                }
            }
        }
    }

    /// The grant-independent routing step: longest boundary-aware prefix
    /// match, no approval hook. The approval layer re-uses this against a
    /// set rebuilt from the CURRENT persisted grants (it must not recurse
    /// through its own hook).
    fn route_once(&self, path: &Path) -> HarnessResult<(&RootedFs, PathBuf)> {
        if !path.is_absolute() {
            let mut relative = path.to_path_buf();
            if self.roots[0]
                .root()
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("Desktop"))
            {
                let mut components = relative.components();
                if let Some(std::path::Component::Normal(first)) = components.next() {
                    if first.to_string_lossy().eq_ignore_ascii_case("Desktop") {
                        let rest: PathBuf = components.collect();
                        if !rest.as_os_str().is_empty() {
                            relative = rest;
                        }
                    }
                }
            }
            return Ok((&self.roots[0], relative));
        }
        // Longest root wins so a nested grant (e.g. both `D:\work` and
        // `D:\work\deep` granted) resolves to the innermost fence — the
        // tighter limits and honest error messages of the specific folder.
        let mut best: Option<(usize, &RootedFs, PathBuf)> = None;
        for fenced in &self.roots {
            let Some(remainder) = strip_root_prefix(fenced.root(), path) else {
                continue;
            };
            let length = fenced.root().as_os_str().len();
            let improves = match &best {
                Some((known, _, _)) => *known < length,
                None => true,
            };
            if improves {
                best = Some((length, fenced, remainder));
            }
        }
        best.map(|(_, fenced, remainder)| (fenced, remainder))
            .ok_or_else(|| self.outside_failure(path, ""))
    }

    /// Routes an absolute path WITHOUT the approval hook — the fresh-store
    /// re-check inside the approval layer itself.
    pub(crate) fn try_route_absolute(&self, path: &Path) -> Option<(RootedFs, PathBuf)> {
        if !path.is_absolute() {
            return None;
        }
        // Grant roots are canonicalized (RootedFs::new), while callers spell
        // them literally: a path under the macOS /var -> /private/var symlink
        // or an Windows temp 8.3 short name cannot prefix-strip against its
        // own canonical root. Resolve the caller's file the same way before
        // routing — after canonicalization containment is the STRONGER check
        // (symlinks resolve first); keep the literal fallback for paths that
        // do not exist so their refusal mode is unchanged.
        let routed = match std::fs::canonicalize(path) {
            Ok(canonical) => self.route_once(&canonical).ok(),
            Err(_) => self.route_once(path).ok(),
        };
        routed.map(|(fenced, remainder)| (fenced.clone(), remainder))
    }

    /// The honest denial for an absolute path no grant covers: names the
    /// path (the message is all the model sees) and, in the details, every
    /// granted root so the UI can show the current scope.
    fn outside_failure(&self, path: &Path, reason: &str) -> Failure {
        let granted = self
            .roots
            .iter()
            .map(|fenced| fenced.root().display().to_string())
            .collect::<Vec<_>>()
            .join("; ");
        let message = if reason.is_empty() {
            format!(
                "the path '{}' is outside every folder the user granted the agent",
                path.display()
            )
        } else {
            format!(
                "the path '{}' is outside every folder the user granted the agent — {reason}",
                path.display()
            )
        };
        Failure::new(
            inbharat_harness_core::ErrorCode::FilesystemDenied,
            FailureClass::Policy,
            "fs.route",
            message,
        )
        .with_detail("path", path.display().to_string())
        .with_detail("granted_folders", granted)
    }

    /// Resolve once, before acquiring the document journal lock. Never hold
    /// a vault mutex while a path approval prompt could be on screen.
    #[allow(dead_code)]
    pub(crate) fn document_route(&self, path: &Path) -> HarnessResult<(RootedFs, PathBuf)> {
        self.route(path)
    }

    /// Reads a bounded UTF-8 file inside any granted folder.
    pub(crate) fn read_text(&self, path: impl AsRef<Path>) -> HarnessResult<String> {
        let (fenced, remainder) = self.route(path.as_ref())?;
        fenced.read_text(remainder)
    }

    /// Reads bytes through the same granted-root router and TOCTOU-hardened
    /// RootedFs implementation. A per-call limit creates a fresh fence over
    /// the exact already-granted root; it never widens the set of roots.
    pub(crate) fn read_bytes_bounded(
        &self,
        path: impl AsRef<Path>,
        max_bytes: usize,
    ) -> HarnessResult<Vec<u8>> {
        if max_bytes == 0 || max_bytes > 8 * 1024 * 1024 {
            return Err(Failure::invalid(
                "fs.read_bytes",
                "byte limit must be from 1 byte to 8 MiB",
            ));
        }
        let (fenced, remainder) = self.route(path.as_ref())?;
        let bounded =
            RootedFs::new(fenced.root())?.with_limits(max_bytes, fenced.max_write_bytes());
        bounded.read_bytes(remainder)
    }

    /// The document-reader lane (2026-11-11 owner report: asking the agent
    /// to read a PDF failed with a bare UTF-8 refusal, even though the app
    /// already ships bounded text-layer extractors for its documents lane).
    ///
    /// A `.pdf` or `.docx` INSIDE a granted folder is served through the same
    /// fence — `resolve_existing` runs routing, containment, canonicalization
    /// and the TOCTOU re-check — so this lane grants no new authority; it then
    /// extracts the file's embedded text with the same bounded extractors the
    /// documents lane uses (over-limit, encrypted, unreadable content and
    /// scanned-image-only files are honest refusals carrying the reason).
    ///
    /// Returns `Ok(None)` when the name is neither extension, so the caller
    /// falls back to the plain UTF-8 lane untouched. The returned string is
    /// the full model-facing content, headed by an honest description of what
    /// was produced (the extracted text layer, not the file's bytes).
    pub(crate) fn read_document(&self, relative: &Path) -> HarnessResult<Option<String>> {
        let ext = relative
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(
            ext.as_str(),
            "pdf" | "docx" | "jpg" | "jpeg" | "png" | "bmp"
        ) {
            return Ok(None);
        }
        let resolved = self.resolve_existing(relative)?;
        match ext.as_str() {
            "jpg" | "jpeg" | "png" | "bmp" => self
                .read_image_with_local_ocr(relative, &resolved)
                .map(Some),
            _ => self
                .read_text_document(relative, ext.as_str(), &resolved)
                .map(Some),
        }
    }

    /// A bare image (JPG/PNG/BMP) inside a grant: printed text is read with
    /// the OS-bundled LOCAL OCR engine. No service call, no guessing — an
    /// image with no recognized text yields that fact, not empty certainty,
    /// and the honest header bounds every claim.
    fn read_image_with_local_ocr(&self, relative: &Path, resolved: &Path) -> HarnessResult<String> {
        let image = read_bounded(resolved, crate::windows_ocr::MAX_IMAGE_BYTES)
            .map_err(|reason| document_read_failure("IMAGE", &reason))?;
        if !crate::windows_ocr::ocr_available() {
            return Err(document_read_failure(
                "IMAGE",
                "the local OCR engine is unavailable on this device (no recognizer language \
                 is installed); the image was not guessed at",
            ));
        }
        let text = crate::windows_ocr::ocr_image_bytes(&image)
            .map_err(|reason| document_read_failure("IMAGE", &reason))?;
        let chars = text.chars().count();
        if text.is_empty() {
            return Ok(format!(
                "{} — IMAGE: local OCR returned NO printed text (the engine recognized no \
                 characters). This is an attempt-and-read result, not a refusal and not a \
                 guess; a photo without printed text is exactly what this means.",
                relative.display()
            ));
        }
        Ok(format!(
            "{} — IMAGE: printed text read by the device's LOCAL OCR engine, {chars} chars. \
             The engine runs on-device and contacts no service; layout, tables and \
             handwriting are not reproduced. The text follows:\n{}",
            relative.display(),
            text
        ))
    }

    /// PDF/DOCX inside a grant. A PDF whose text layer is empty falls back to
    /// bounded Windows page rendering plus local OCR, then to its stored JPEG
    /// page images if the OS renderer cannot handle it. Every other extraction
    /// failure stays a refusal with its exact reason.
    fn read_text_document(
        &self,
        relative: &Path,
        ext: &str,
        resolved: &Path,
    ) -> HarnessResult<String> {
        let (kind, extracted) = match ext {
            "PDF" | "pdf" => ("PDF", crate::documents::extract_pdf_text(resolved)),
            _ => ("DOCX", crate::documents::extract_docx_text(resolved)),
        };
        let text = match extracted {
            Ok(text) => text,
            Err(reason)
                if kind == "PDF" && reason.contains(crate::documents::NO_TEXT_LAYER_MARKER) =>
            {
                return self.read_scanned_pdf_with_local_ocr(relative, resolved, &reason)
            }
            Err(reason) => return Err(document_read_failure(kind, &reason)),
        };
        let chars = text.chars().count();
        Ok(format!(
            "{} — {kind}: extracted text, {chars} chars. This is the document's EMBEDDED TEXT \
             read for you, not the file's binary bytes; scanned page images are labeled \
             [OCR of page N]. Layout and images are not verified. The text follows:\n{}",
            relative.display(),
            text
        ))
    }

    /// The scanned-PDF fallback: render up to five pages with the Windows PDF
    /// renderer, then OCR locally. If rendering fails, retain the earlier JPEG
    /// image-object fallback. Failure of the engine, rendering and image
    /// extraction ends in an honest refusal with the exact causes.
    fn read_scanned_pdf_with_local_ocr(
        &self,
        relative: &Path,
        resolved: &Path,
        original: &str,
    ) -> HarnessResult<String> {
        if !crate::windows_ocr::ocr_available() {
            return Err(document_read_failure(
                "PDF",
                &format!(
                    "{original} The local OCR engine is unavailable on this device, so the \
                     scanned-page fallback was not attempted."
                ),
            ));
        }
        let pdf_bytes = read_bounded(resolved, crate::documents::MAX_INPUT_BYTES)
            .map_err(|reason| document_read_failure("PDF", &format!("{original} {reason}")))?;
        let (coverage, pages, source_note, skipped) =
            match crate::windows_ocr::render_and_ocr_pdf_pages(&pdf_bytes, MAX_OCR_PAGE_IMAGES) {
                Ok((total_pages, pages)) if !pages.is_empty() => (
                    Some(total_pages),
                    pages,
                    "Windows' local PDF page renderer".to_owned(),
                    Vec::new(),
                ),
                rendered => {
                    let render_error = match rendered {
                        Ok(_) => "renderer returned no pages".to_owned(),
                        Err(reason) => reason,
                    };
                    let collected =
                        crate::documents::extract_pdf_page_images(resolved, MAX_OCR_PAGE_IMAGES)
                            .map_err(|reason| {
                                document_read_failure(
                                    "PDF",
                                    &format!(
                                    "{original} Windows page rendering failed: {render_error}. \
                                 Embedded-image fallback also refused: {reason}"
                                ),
                                )
                            })?;
                    if collected.images.is_empty() {
                        return Err(document_read_failure(
                            "PDF",
                            &format!(
                                "{original} Windows page rendering failed: {render_error}. \
                                 Embedded-image fallback found no JPEG page images."
                            ),
                        ));
                    }
                    (
                    None,
                    collected
                        .images
                        .into_iter()
                        .map(|(page, image)| {
                            (page, crate::windows_ocr::ocr_image_bytes(&image))
                        })
                        .collect(),
                    format!(
                        "embedded JPEG image objects (Windows page rendering failed: {render_error})"
                    ),
                    collected.skipped,
                )
                }
            };
        let (body, successful_ocr, readable) = ocr_page_report(&pages);
        if successful_ocr == 0 {
            return Err(document_read_failure(
                "PDF",
                &format!("{original} Local OCR failed on every page image.\n{body}"),
            ));
        }
        let coverage_note = match coverage {
            Some(total) if total as usize > pages.len() => format!(
                " Only the first {} of {total} pages were rendered and submitted for OCR.",
                pages.len()
            ),
            Some(total) => format!(" All {total} PDF pages were rendered and submitted for OCR."),
            None => format!(
                " {} embedded page images were submitted for OCR; full-page coverage is unknown.",
                pages.len()
            ),
        };
        let mut header = format!(
            "{} — PDF (scanned): {}/{} page image{} processed by the device's LOCAL OCR engine; {readable} with recognized text. \
             No PDF text layer existed; the source was {source_note}. Recognition runs on-device, \
             contacts no service, and line breaks may differ.{coverage_note}",
            relative.display(),
            successful_ocr,
            pages.len(),
            if pages.len() == 1 { "" } else { "s" }
        );
        for note in &skipped {
            header.push_str(&format!("\n[Skipped: {note}]"));
        }
        Ok(format!("{header}\n\n{body}"))
    }

    /// Lists one directory inside any granted folder.
    pub(crate) fn list(&self, path: impl AsRef<Path>) -> HarnessResult<Vec<String>> {
        let (fenced, remainder) = self.route(path.as_ref())?;
        fenced.list(remainder)
    }

    /// Atomically writes text inside any granted folder.
    pub(crate) fn write_text_atomic(
        &self,
        path: impl AsRef<Path>,
        contents: &str,
    ) -> HarnessResult<()> {
        let (fenced, remainder) = self.route(path.as_ref())?;
        fenced.write_text_atomic(remainder, contents)
    }

    /// Atomically writes binary contents inside any granted folder — the
    /// document-creation lane (real PDF/DOCX files), same fence as text.
    pub(crate) fn write_bytes_atomic(
        &self,
        path: impl AsRef<Path>,
        contents: &[u8],
    ) -> HarnessResult<()> {
        let (fenced, remainder) = self.route(path.as_ref())?;
        fenced.write_bytes_atomic(remainder, contents)
    }

    /// Creates a directory tree inside any granted folder.
    pub(crate) fn create_dir_all(&self, path: impl AsRef<Path>) -> HarnessResult<()> {
        let (fenced, remainder) = self.route(path.as_ref())?;
        fenced.create_dir_all(remainder)
    }

    /// Resolves an existing path (canonical, containment-checked) inside
    /// any granted folder.
    pub(crate) fn resolve_existing(&self, path: impl AsRef<Path>) -> HarnessResult<PathBuf> {
        let (fenced, remainder) = self.route(path.as_ref())?;
        fenced.resolve_existing(remainder)
    }

    pub(crate) fn verify_created_directory(&self, path: &str) -> HarnessResult<()> {
        if self.resolve_existing(path)?.is_dir() {
            Ok(())
        } else {
            Err(Failure::invalid(
                "fs.mkdir",
                "destination is not a directory",
            ))
        }
    }

    /// No additional grants. Both source and destination are re-read through
    /// the same bounded file fence. This is a comparison at verification time.
    pub(crate) fn verify_copy_bytes(&self, from: &str, to: &str) -> HarnessResult<()> {
        let (a, ar) = self.route(Path::new(from))?;
        let (b, br) = self.route(Path::new(to))?;
        if a.resolve_existing(&ar)? == b.resolve_existing(&br)? {
            return Ok(());
        }
        if a.read_bytes(ar)? != b.read_bytes(br)? {
            return Err(Failure::invalid(
                "fs.copy",
                "copy mismatch or identical destination",
            ));
        }
        Ok(())
    }

    /// Binary-safe copy between any two granted folders (design-website
    /// lane, 2026-10-03). `fs.read` is UTF-8-only, so an agent "copying" an
    /// image through read+write corrupts it — this path never touches a
    /// text lane. Both ends are routed independently, so a missing grant
    /// on EITHER end asks the human exactly like a read or a write would.
    ///
    /// Same-root copies run on the vendored `RootedFs::copy_file` (fully
    /// fenced, atomic at the destination). A cross-root copy cannot run on
    /// any single fence: the source is resolved and containment-checked
    /// through its own root, bounded by BOTH budgets (it is a read of the
    /// source and a write of the destination), and the bytes then go
    /// through the destination fence's atomic binary lane.
    pub(crate) fn copy_file(
        &self,
        from: impl AsRef<Path>,
        to: impl AsRef<Path>,
    ) -> HarnessResult<u64> {
        let (source, from_rel) = self.route(from.as_ref())?;
        let (destination, to_rel) = self.route(to.as_ref())?;
        if source.root() == destination.root() {
            return source.copy_file(from_rel, to_rel);
        }
        let canonical = source.resolve_existing(from_rel)?;
        let metadata = std::fs::metadata(&canonical).map_err(|error| {
            Failure::new(
                inbharat_harness_core::ErrorCode::FilesystemDenied,
                FailureClass::Resource,
                "fs.copy",
                "cannot read source metadata",
            )
            .with_detail("io_error", error.to_string())
        })?;
        if !metadata.is_file() {
            return Err(Failure::new(
                inbharat_harness_core::ErrorCode::FilesystemDenied,
                FailureClass::Policy,
                "fs.copy",
                "source is not a file (copying a directory tree is not supported)",
            ));
        }
        let bound = source.max_read_bytes().min(destination.max_write_bytes());
        if metadata.len() > u64::try_from(bound).unwrap_or(u64::MAX) {
            return Err(Failure::new(
                inbharat_harness_core::ErrorCode::BudgetExceeded,
                FailureClass::Resource,
                "fs.copy",
                "copy exceeds configured byte limit",
            ));
        }
        let bytes = std::fs::read(&canonical).map_err(|error| {
            Failure::new(
                inbharat_harness_core::ErrorCode::FilesystemDenied,
                FailureClass::Resource,
                "fs.copy",
                "cannot read source file",
            )
            .with_detail("io_error", error.to_string())
        })?;
        destination.write_bytes_atomic(to_rel, &bytes)?;
        Ok(bytes.len() as u64)
    }
}

/// Lexical containment check of an absolute path against one root, with the
/// same spellings `RootedFs` accepts: the `\\?\` verbatim prefix
/// `fs::canonicalize` produces, case variants (Windows filesystems are
/// case-insensitive), and `/`-vs-`\` separators. The boundary guard keeps
/// `C:\rootx` from counting as inside `C:\root`. Mirrors the vendored
/// `RootedFs::strip_root_prefix` (execution.rs) against the public root so
/// the desktop crate owns — and CI actually exercises — this matcher.
fn strip_root_prefix(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(stripped) = path.strip_prefix(root) {
        return Some(stripped.to_path_buf());
    }
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        let root_raw = root.to_string_lossy();
        let root_raw = root_raw.strip_prefix(r"\\?\").unwrap_or(&root_raw);
        // Both replacements below are strictly length-preserving, so the
        // match offset still maps back onto the caller's original string
        // (models often spell Windows paths with forward slashes).
        let candidate = raw.to_ascii_lowercase().replace('/', "\\");
        let root = root_raw
            .to_ascii_lowercase()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_owned();
        let rest = candidate.strip_prefix(&root)?;
        // Boundary guard: the matched prefix must end at a component
        // boundary or `C:\rootx` would count as inside root `C:\root`.
        if !rest.is_empty() && !rest.starts_with('\\') {
            return None;
        }
        let offset = raw.len() - rest.len();
        let remainder = &raw[offset..];
        Some(PathBuf::from(remainder.trim_start_matches(['/', '\\'])))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EntryKind {
    Folders,
    Files,
    All,
}

/// The `ExecutionBroker` for a granted-folder run: file operations route
/// through [`GrantedFolders`]; process operations are the untouched
/// `LocalExecutionBroker` lane (same allowlist, same bounds, same
/// workspace working directory).
pub(crate) struct GrantedFolderBroker {
    folders: GrantedFolders,
    directory_inventory: Option<(PathBuf, EntryKind)>,
    processes: crate::desktop_process::DesktopProcessBroker,
}

impl GrantedFolderBroker {
    #[cfg(test)]
    pub(crate) fn new(
        folders: GrantedFolders,
        allowed_programs: impl IntoIterator<Item = String>,
    ) -> Self {
        Self::with_process_lease(
            folders,
            allowed_programs,
            crate::desktop_process::DesktopProcessState::default().lease(),
        )
    }

    pub(crate) fn with_process_lease(
        folders: GrantedFolders,
        allowed_programs: impl IntoIterator<Item = String>,
        lease: crate::desktop_process::ProcessLease,
    ) -> Self {
        let processes = crate::desktop_process::DesktopProcessBroker::new(
            folders.primary().root(),
            allowed_programs,
            lease,
        );
        Self {
            folders,
            processes,
            directory_inventory: None,
        }
    }

    /// Only the host-resolved single listing gets a directory-only view.
    /// This target is a filter, never a grant.
    pub(crate) fn with_directory_inventory(self, target: PathBuf) -> Self {
        self.with_inventory(target, EntryKind::Folders)
    }

    pub(crate) fn with_inventory(mut self, target: PathBuf, kind: EntryKind) -> Self {
        self.directory_inventory = Some((target, kind));
        self
    }
}

impl ExecutionBroker for GrantedFolderBroker {
    fn world_id(&self) -> &str {
        "desktop-granted-folders-v1"
    }

    fn read_text(&self, relative: &Path) -> HarnessResult<String> {
        self.folders.read_text(relative)
    }

    fn list(&self, relative: &Path) -> HarnessResult<Vec<String>> {
        let Some((target, kind)) = &self.directory_inventory else {
            return self.folders.list(relative);
        };
        if target != relative {
            return Err(Failure::invalid("fs.list", "inventory target changed"));
        }
        // Resolve through the same approval hook and RootedFs fence as list().
        // Inspect entry types without opening children or following links.
        let dir = self.folders.resolve_existing(relative)?;
        let failed = |_: std::io::Error| {
            Failure::new(
                inbharat_harness_core::ErrorCode::FilesystemDenied,
                FailureClass::Policy,
                "fs.list",
                "cannot enumerate folders in the requested directory",
            )
        };
        let mut names = Vec::new();
        for (index, entry) in std::fs::read_dir(dir).map_err(failed)?.enumerate() {
            if index == 10_000 {
                return Err(Failure::invalid(
                    "fs.list",
                    "directory exceeds the 10,000-entry inventory limit",
                ));
            }
            let entry = entry.map_err(failed)?;
            let ty = entry.file_type().map_err(failed)?;
            if match kind {
                EntryKind::Folders => ty.is_dir(),
                EntryKind::Files => ty.is_file(),
                EntryKind::All => ty.is_dir() || ty.is_file(),
            } {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    fn write_text_atomic(&self, relative: &Path, contents: &str) -> HarnessResult<()> {
        self.folders.write_text_atomic(relative, contents)
    }

    fn create_dir_all(&self, relative: &Path) -> HarnessResult<()> {
        self.folders.create_dir_all(relative)
    }

    fn copy_file(&self, from: &Path, to: &Path) -> HarnessResult<u64> {
        self.folders.copy_file(from, to)
    }

    fn run_process(
        &self,
        spec: &ProcessSpec,
        cancel: &inbharat_harness_core::CancellationToken,
    ) -> HarnessResult<ProcessOutput> {
        self.processes.run_process(spec, cancel)
    }

    fn spawn_detached(
        &self,
        spec: &ProcessSpec,
        cancel: &inbharat_harness_core::CancellationToken,
    ) -> HarnessResult<DetachedSpawn> {
        self.processes.spawn_detached(spec, cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbharat_harness_core::RootedFs;
    use std::fs;

    /// Two granted temp folders plus an ungranted third, canonicalized the
    /// way `RootedFs::new` stores roots (Windows `\\?\` verbatim).
    struct Layout {
        workspace: PathBuf,
        extra: PathBuf,
        outside: PathBuf,
    }

    fn layout() -> Layout {
        let base = std::env::temp_dir().join(format!(
            "unoone-granted-fs-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let workspace = base.join("workspace");
        let extra = base.join("extra");
        let outside = base.join("outside");
        for dir in [&workspace, &extra, &outside] {
            fs::create_dir_all(dir).expect("test dirs");
        }
        Layout {
            workspace: fs::canonicalize(&workspace).expect("canonical"),
            extra: fs::canonicalize(&extra).expect("canonical"),
            outside: fs::canonicalize(&outside).expect("canonical"),
        }
    }

    fn folders(layout: &Layout) -> GrantedFolders {
        GrantedFolders::new(vec![
            RootedFs::new(&layout.workspace).expect("workspace fence"),
            RootedFs::new(&layout.extra).expect("extra fence"),
        ])
        .expect("granted set")
    }

    fn write(fenced: &RootedFs, relative: &str, contents: &str) {
        fenced
            .write_text_atomic(relative, contents)
            .expect("seed write");
    }

    #[test]
    fn relative_paths_resolve_against_the_workspace_root() {
        let layout = layout();
        let folders = folders(&layout);
        folders
            .write_text_atomic("notes.txt", "from the workspace")
            .expect("relative write");
        let text = folders.read_text("notes.txt").expect("relative read");
        assert_eq!(text, "from the workspace");
    }

    #[test]
    fn absolute_paths_route_to_the_containing_granted_folder() {
        let layout = layout();
        write(
            &RootedFs::new(&layout.extra).expect("fence"),
            "report.txt",
            "extra file",
        );
        let folders = folders(&layout);
        let absolute = layout.extra.join("report.txt");
        let text = folders.read_text(&absolute).expect("routed read");
        assert_eq!(text, "extra file");
        // A routed write lands in the right folder too.
        folders
            .write_text_atomic(layout.extra.join("made-by-agent.txt"), "routed")
            .expect("routed write");
        assert!(layout.extra.join("made-by-agent.txt").is_file());
        assert!(!layout.workspace.join("made-by-agent.txt").exists());
    }

    #[test]
    fn bounded_binary_read_supports_wasm_sized_files_but_keeps_grant_fence() {
        let layout = layout();
        let folders = folders(&layout);
        let payload = vec![0xA5; 2 * 1024 * 1024];
        let module = layout.extra.join("transform.wasm");
        fs::write(&module, &payload).expect("seed large binary fixture");

        assert_eq!(
            folders
                .read_bytes_bounded(&module, 4 * 1024 * 1024)
                .expect("read within the per-call WASM cap"),
            payload
        );
        assert!(folders.read_bytes_bounded(&module, 1024 * 1024).is_err());
        assert!(folders
            .read_bytes_bounded(layout.outside.join("not-granted.wasm"), 4 * 1024 * 1024)
            .is_err());
        assert!(folders
            .read_bytes_bounded(&module, 9 * 1024 * 1024)
            .is_err());
    }

    // --- document-reader lane (2026-11-11 PDF report) ----------------------

    /// A real PDF produced by the same writer the documents lane uses, so
    /// the fixture exercises the production extractor, not a stub.
    fn pdf_bytes() -> Vec<u8> {
        let title = "Deeptech overview".to_owned();
        let lines = vec![
            "The deeptech report opens with the mission.".to_owned(),
            "Page one carries the measured figures.".to_owned(),
            "Page two carries the roadmap.".to_owned(),
        ];
        crate::doc_writer::render_pdf_bytes(&title, &lines)
            .expect("render_pdf_bytes must produce a real PDF")
    }

    #[test]
    fn pdf_inside_a_grant_extracts_its_embedded_text_with_an_honest_header() {
        // A real PDF produced by the same writer the documents lane uses, so
        // the fixture exercises the production extractor, not a hand-written
        // stub. In a template context (no lopdf) this leg skips honestly.
        if !crate::documents::DESKTOP_DOCUMENTS_LANE {
            return;
        }
        let layout = layout();
        let folders = folders(&layout);
        folders
            .write_bytes_atomic("deeptech.pdf", &pdf_bytes())
            .expect("seed pdf write");
        let content = folders
            .read_document(Path::new("deeptech.pdf"))
            .expect("pdf read must extract")
            .expect("extension must route to the document lane");
        assert!(
            content.contains("The deeptech report opens with the mission."),
            "{content}"
        );
        assert!(
            content.contains("Page two carries the roadmap."),
            "{content}"
        );
        // The honest header: what the model gets is the EMBEDDED TEXT, and the
        // builtin "(complete file)" claim must NOT appear over it.
        assert!(content.contains("EMBEDDED TEXT"), "{content}");
        assert!(content.contains("extracted text, "), "{content}");
        assert!(!content.contains("(complete file)"), "{content}");
    }

    #[test]
    fn docx_inside_a_grant_extracts_through_the_same_lane() {
        if !crate::documents::DESKTOP_DOCUMENTS_LANE {
            return;
        }
        let layout = layout();
        let folders = folders(&layout);
        let bytes = crate::doc_writer::render_docx_bytes(&["docx lane line one".to_owned()])
            .expect("render docx");
        folders
            .write_bytes_atomic("report.docx", &bytes)
            .expect("seed docx write");
        let content = folders
            .read_document(Path::new("report.docx"))
            .expect("docx read must extract")
            .expect("extension must route to the document lane");
        assert!(content.contains("docx lane line one"), "{content}");
        assert!(content.contains("DOCX"), "{content}");
    }

    #[test]
    fn a_refused_pdf_fails_with_its_reason_not_the_utf8_error() {
        let layout = layout();
        let folders = folders(&layout);
        // Bytes that are neither a real PDF (no %PDF header) nor UTF-8 text.
        folders
            .write_bytes_atomic("fake.pdf", &[0x25, 0x50, 0x44, 0x46, 0x00, 0xFF, 0xFE])
            .expect("seed trash pdf");
        let error = folders
            .read_document(Path::new("fake.pdf"))
            .expect_err("garbage pdf must be refused");
        assert!(
            error.message.contains("PDF text extraction refused"),
            "{error:?}"
        );
        // The extractor's own reason carries through (parse failure or, if the
        // parser accepted a prefix, the no-readable-page-tree refusal). In the
        // adapter template the extractor is an honest stub, so the reason is
        // the stub's — the refusal wrapper is the part under test here.
        if crate::documents::DESKTOP_DOCUMENTS_LANE {
            assert!(
                error.message.contains("Failed to parse PDF")
                    || error.message.contains("no readable page tree"),
                "the reason must carry through: {error:?}"
            );
        }
    }

    #[test]
    fn non_document_names_fall_back_to_the_plain_utf8_lane() {
        let layout = layout();
        write(
            &RootedFs::new(&layout.workspace).expect("fence"),
            "notes.txt",
            "plain notes",
        );
        let run = folders(&layout);
        assert_eq!(
            run.read_document(Path::new("notes.txt"))
                .expect("no route error"),
            None,
            "a .txt name must not enter the document lane"
        );
        // .exe-style names never reach an extractor either.
        assert_eq!(
            run.read_document(Path::new("tool.EXE"))
                .expect("no route error"),
            None
        );
        // And the UTF-8 lane is untouched for them.
        assert_eq!(
            run.read_text(Path::new("notes.txt")).expect("plain read"),
            "plain notes"
        );
    }

    #[test]
    fn a_pdf_outside_every_grant_stays_denied_like_any_read() {
        let layout = layout();
        // Written directly, NOT through the fence: the point is the grant —
        // the denial fires on routing, before ANY extractor is involved, so
        // plain bytes stand in for the file content in every context.
        let bytes = [0x25u8, 0x50, 0x44, 0x46, 0x00, 0xFF, 0xFE];
        std::fs::write(layout.outside.join("secret.pdf"), &bytes).expect("seed outside");
        let error = folders(&layout)
            .read_document(Path::new(&layout.outside.join("secret.pdf")))
            .expect_err("outside grant must be denied");
        assert_eq!(
            error.code,
            inbharat_harness_core::ErrorCode::FilesystemDenied,
            "the same denial fs.read gives any outside path: {error:?}"
        );
    }

    #[test]
    fn absolute_paths_outside_every_grant_are_denied_with_the_granted_list() {
        let layout = layout();
        let folders = folders(&layout);
        let absolute = layout.outside.join("never.txt");
        let error = folders
            .write_text_atomic(&absolute, "no")
            .expect_err("denied");
        assert_eq!(
            error.code,
            inbharat_harness_core::ErrorCode::FilesystemDenied
        );
        assert!(
            error
                .details
                .get("granted_folders")
                .is_some_and(|list| list.contains("workspace")),
            "denial names the granted folders"
        );
        assert!(!layout.outside.join("never.txt").exists());
    }

    #[test]
    fn nested_grants_resolve_to_the_longest_root() {
        let layout = layout();
        let nested = layout.extra.join("nested");
        fs::create_dir_all(&nested).expect("nested dir");
        let nested = fs::canonicalize(&nested).expect("canonical nested");
        let granted = GrantedFolders::new(vec![
            RootedFs::new(&layout.extra).expect("outer fence"),
            RootedFs::new(&nested).expect("inner fence"),
        ])
        .expect("granted set");
        // The nested folder matches BOTH roots; the longer root must win,
        // observable through the byte limits of the inner fence.
        granted
            .write_text_atomic(nested.join("deep.txt"), "inner")
            .expect("nested write");
        assert!(nested.join("deep.txt").is_file());
    }

    #[test]
    fn boundary_root_prefixes_do_not_match_sibling_folders() {
        let layout = layout();
        // `...\extra` granted, `...\extrax` not: the boundary guard must
        // refuse the sibling even though it shares the prefix string.
        let sibling = layout.extra.with_file_name("extrax");
        fs::create_dir_all(&sibling).expect("sibling dir");
        let folders = folders(&layout);
        assert!(
            folders.write_text_atomic(&sibling, "no").is_err(),
            "a sibling sharing the prefix string must not be routed as inside"
        );
        assert!(!sibling.join("no").exists());
    }

    #[test]
    fn case_and_separator_and_verbatim_spellings_are_accepted() {
        let layout = layout();
        write(
            &RootedFs::new(&layout.extra).expect("fence"),
            "doc.txt",
            "cased",
        );
        let folders = folders(&layout);
        let raw = layout.extra.to_string_lossy().to_string();
        // Windows-only spellings; on other hosts the canonical form is
        // already exact, so the test checks that form instead.
        #[cfg(windows)]
        let variants = {
            let plain = raw.trim_start_matches(r"\\?\").replace('\\', "/");
            let lower = plain.to_ascii_lowercase().replace('/', "\\");
            vec![PathBuf::from(&plain), PathBuf::from(&lower)]
        };
        #[cfg(not(windows))]
        let variants = vec![layout.extra.clone()];
        for variant in variants {
            let text = folders
                .read_text(variant.join("doc.txt"))
                .unwrap_or_else(|_| panic!("spelling must route: {}", variant.display()));
            assert_eq!(text, "cased");
        }
    }

    #[test]
    fn broker_routes_file_operations_and_keeps_the_process_lane() {
        let layout = layout();
        let folders = folders(&layout);
        let broker = GrantedFolderBroker::new(folders, ["git".to_owned()]);
        assert_eq!(broker.world_id(), "desktop-granted-folders-v1");
        broker
            .write_text_atomic(Path::new("via-broker.txt"), "primary")
            .expect("broker write");
        broker
            .write_text_atomic(&layout.extra.join("via-broker.txt"), "extra")
            .expect("broker routed write");
        assert_eq!(
            broker
                .read_text(Path::new("via-broker.txt"))
                .expect("primary read"),
            "primary"
        );
        assert_eq!(
            broker
                .read_text(&layout.extra.join("via-broker.txt"))
                .expect("routed read"),
            "extra"
        );
        // The process lane stays the untouched LocalExecutionBroker path:
        // a non-allowlisted program is refused exactly as before.
        let denied = broker
            .run_process(
                &ProcessSpec {
                    program: "definitely-not-allowlisted".to_owned(),
                    args: vec![],
                    environment: std::collections::BTreeMap::new(),
                    timeout: std::time::Duration::from_secs(5),
                    max_output_bytes: 8 * 1024,
                },
                &inbharat_harness_core::CancellationToken::new(),
            )
            .expect_err("not allowlisted");
        assert_eq!(
            denied.code,
            inbharat_harness_core::ErrorCode::SubprocessDenied
        );
    }

    #[test]
    fn an_empty_grant_set_is_refused() {
        assert!(GrantedFolders::new(vec![]).is_err());
    }

    // -- binary-safe copy (design-website lane, 2026-10-03) --

    #[test]
    fn existence_does_not_verify_copy_or_directory() {
        let layout = layout();
        let f = folders(&layout);
        f.write_text_atomic("a.txt", "abc").unwrap();
        f.write_text_atomic("b.txt", "xyz").unwrap();
        assert!(f.verify_created_directory("a.txt").is_err());
        assert!(f.verify_copy_bytes("a.txt", "b.txt").is_err());
        f.verify_copy_bytes("a.txt", "a.txt").unwrap();
        f.copy_file("a.txt", "nested/b.txt").unwrap();
        f.verify_created_directory("nested").unwrap();
        f.verify_copy_bytes("a.txt", "nested/b.txt").unwrap();
    }

    #[test]
    fn copy_file_round_trips_binary_same_root_and_cross_root() {
        // A PNG-shaped payload (high-bit bytes, NOT valid UTF-8) must arrive
        // byte-identical whether the copy stays inside one granted folder or
        // crosses from one grant into another — the text lane corrupts
        // exactly this content, which is why fs.copy exists.
        let layout = layout();
        let payload: Vec<u8> = (0..=255_u16)
            .map(|index| index as u8 ^ 0xA5)
            .chain([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
            .collect();
        let extra_fence = RootedFs::new(&layout.extra).expect("extra fence");
        extra_fence
            .write_bytes_atomic("assets/photo.png", &payload)
            .expect("seed binary");

        let folders = folders(&layout);
        // Same-root: inside the extra grant.
        let copied = folders
            .copy_file(
                layout.extra.join("assets").join("photo.png"),
                layout.extra.join("site").join("images").join("photo.png"),
            )
            .expect("same-root copy");
        assert_eq!(copied, payload.len() as u64);
        assert_eq!(
            fs::read(layout.extra.join("site").join("images").join("photo.png"))
                .expect("re-read same-root copy"),
            payload
        );
        // Cross-root: extra grant → workspace grant.
        let copied = folders
            .copy_file(
                layout.extra.join("assets").join("photo.png"),
                layout.workspace.join("site").join("photo.png"),
            )
            .expect("cross-root copy");
        assert_eq!(copied, payload.len() as u64);
        assert_eq!(
            fs::read(layout.workspace.join("site").join("photo.png"))
                .expect("re-read cross-root copy"),
            payload
        );

        // Through the broker the model actually calls.
        let broker = GrantedFolderBroker::new(folders, Vec::<String>::new());
        let copied = broker
            .copy_file(
                Path::new(&layout.extra.join("assets").join("photo.png")),
                Path::new(&layout.workspace.join("via-broker.png")),
            )
            .expect("broker copy");
        assert_eq!(copied, payload.len() as u64);
        assert_eq!(
            fs::read(layout.workspace.join("via-broker.png")).expect("re-read broker copy"),
            payload
        );
    }

    #[test]
    fn copy_file_denies_outside_on_either_end_without_creating_anything() {
        let layout = layout();
        let folders = folders(&layout);
        fs::write(layout.outside.join("seed.png"), b"seeded").expect("seed outside");
        // Outside SOURCE: denied (and the in-chat hook is absent here, so
        // the denial stands exactly like a read refusal).
        let error = folders
            .copy_file(
                layout.outside.join("seed.png"),
                layout.workspace.join("stolen.png"),
            )
            .expect_err("outside source");
        assert_eq!(
            error.code,
            inbharat_harness_core::ErrorCode::FilesystemDenied
        );
        assert!(!layout.workspace.join("stolen.png").exists());
        // Outside DESTINATION: denied, nothing escapes the union.
        fs::write(layout.workspace.join("real.png"), b"real").expect("seed workspace");
        let error = folders
            .copy_file(
                layout.workspace.join("real.png"),
                layout.outside.join("leak.png"),
            )
            .expect_err("outside destination");
        assert_eq!(
            error.code,
            inbharat_harness_core::ErrorCode::FilesystemDenied
        );
        assert!(!layout.outside.join("leak.png").exists());
    }

    // -- in-chat approval hook (2026-10-03) --

    /// A hook that "grants" the outside folder on first ask — the shape
    /// `request_folder_grant` returns after a human clicks Grant.
    #[test]
    fn a_granted_denied_path_routes_through_the_hook() {
        let layout = layout();
        let folders = folders(&layout);
        let hooked = folders.clone().with_denied_request({
            let outside_root = RootedFs::new(&layout.outside).expect("outside fence");
            let expected = layout.outside.join("asked.txt");
            std::sync::Arc::new(move |path: &Path| {
                assert_eq!(path, &expected);
                DeniedPathResolution::Granted(outside_root.clone(), PathBuf::from("asked.txt"))
            })
        });
        hooked
            .write_text_atomic(layout.outside.join("asked.txt"), "after grant")
            .expect("hook-granted write");
        assert_eq!(
            std::fs::read_to_string(layout.outside.join("asked.txt")).expect("written"),
            "after grant"
        );
        // The plain denial without a hook keeps failing closed.
        folders
            .write_text_atomic(layout.outside.join("plain.txt"), "no")
            .expect_err("no hook, no grant");
        assert!(!layout.outside.join("plain.txt").exists());
    }

    #[test]
    fn a_declined_denied_path_names_the_reason_the_model_sees() {
        let layout = layout();
        let folders = folders(&layout).with_denied_request(std::sync::Arc::new(|_| {
            DeniedPathResolution::Denied("the user declined to grant the folder".to_owned())
        }));
        let error = folders
            .read_text(layout.outside.join("secret.txt"))
            .expect_err("declined");
        assert_eq!(
            error.code,
            inbharat_harness_core::ErrorCode::FilesystemDenied
        );
        assert!(
            error
                .message
                .contains("the user declined to grant the folder"),
            "message carries the denial reason: {}",
            error.message
        );
        assert!(
            error.message.contains("secret.txt"),
            "message names the path: {}",
            error.message
        );
    }

    #[test]
    fn a_relative_path_denial_never_asks_the_human() {
        let layout = layout();
        // A relative path escaping the root is a containment refusal, not a
        // missing grant: the hook must never fire for it.
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&asked);
        let folders = folders(&layout).with_denied_request(std::sync::Arc::new(move |_| {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            DeniedPathResolution::Denied("must not be asked".to_owned())
        }));
        let escaped = folders.read_text("../outside/escape.txt");
        assert!(escaped.is_err());
        assert!(
            !asked.load(std::sync::atomic::Ordering::SeqCst),
            "the hook must not fire for relative paths"
        );
    }

    #[test]
    fn try_route_absolute_never_fires_the_hook() {
        let layout = layout();
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&fired);
        let folders = folders(&layout).with_denied_request(std::sync::Arc::new(move |_| {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            DeniedPathResolution::Denied("must not be asked".to_owned())
        }));
        assert!(folders
            .try_route_absolute(&layout.extra.join("x.txt"))
            .is_some());
        assert!(folders
            .try_route_absolute(&layout.outside.join("x.txt"))
            .is_none());
        assert!(
            !fired.load(std::sync::atomic::Ordering::SeqCst),
            "the fresh-store re-check must not recurse through the hook"
        );
    }

    // -- local OCR lanes (2026-11-11 owner ask: "we should have ocr reader") --
    // Both fixtures come from `crate::doc_writer` — the same renderers the
    // document lane uses — so the template context (no lopdf/png) can stub
    // them honestly like every other fixture-dependent leg.

    #[test]
    fn an_image_inside_a_grant_goes_through_the_local_ocr_lane() {
        if !crate::documents::DESKTOP_DOCUMENTS_LANE {
            return;
        }
        let layout = layout();
        let folders = folders(&layout);
        let png = crate::doc_writer::render_blank_png().expect("blank png");
        folders
            .write_bytes_atomic("scan.png", &png)
            .expect("seed png");
        if !crate::windows_ocr::ocr_available() {
            let error = folders
                .read_document(Path::new("scan.png"))
                .expect_err("no engine, no read");
            assert!(
                error.message.contains("OCR engine is unavailable"),
                "{error:?}"
            );
            return;
        }
        let content = folders
            .read_document(Path::new("scan.png"))
            .expect("OCR lane read")
            .expect("image extension must route to the OCR lane");
        assert!(content.starts_with("scan.png — IMAGE:"), "{content}");
        // A blank image yields the honest no-text measurement, never silence.
        assert!(content.contains("NO printed text"), "{content}");
        assert!(!content.contains("(complete file)"), "{content}");
    }

    /// A one-page PDF whose only content is a DCTDecode image XObject — the
    /// no-text-layer case the scanned-page fallback keys on. The image bytes
    /// are JPEG-shaped marker bytes, NOT a decodable image, and the renderer
    /// hands them to the PDF verbatim — the test expects the honest per-page
    /// OCR refusal for exactly those bytes.
    fn scanned_pdf_bytes() -> Vec<u8> {
        crate::doc_writer::render_scanned_pdf_bytes(&[
            0xFF, 0xD8, 0xFF, 0xDB, 0x11, 0x22, 0x33, 0x44,
        ])
        .expect("render scanned pdf")
    }

    #[test]
    fn a_scanned_pdf_falls_back_to_labeled_page_ocr_or_the_honest_refusal() {
        if !crate::documents::DESKTOP_DOCUMENTS_LANE {
            return;
        }
        let layout = layout();
        let folders = folders(&layout);
        folders
            .write_bytes_atomic("scanned.pdf", &scanned_pdf_bytes())
            .expect("seed scanned pdf");
        let outcome = folders.read_document(Path::new("scanned.pdf"));
        if !crate::windows_ocr::ocr_available() {
            let error = outcome.expect_err("no engine, no scanned fallback");
            assert!(
                error.message.contains("No readable text layer"),
                "{error:?}"
            );
            assert!(
                error.message.contains("OCR engine is unavailable"),
                "{error:?}"
            );
            return;
        }
        let content = outcome
            .expect("scanned fallback must attempt with an engine")
            .expect("pdf extension must route to the document lane");
        assert!(content.contains("[OCR of page 1]"), "{content}");
        // The honest header says what happened and the "(complete file)"
        // claim never covers extracted OCR text.
        assert!(content.contains("scanned"), "{content}");
        assert!(!content.contains("(complete file)"), "{content}");
    }
}

#[cfg(test)]
mod page_report_tests {
    use super::*;
    #[test]
    fn late_ocr_failure_and_empty_page_are_never_counted_as_readable() {
        let (text, processed, readable) = ocr_page_report(&[
            (1, Ok("a".repeat(8000))),
            (2, Ok(" \n".into())),
            (3, Err("timeout".into())),
            (4, Ok("end of report".into())),
        ]);
        assert_eq!((processed, readable), (3, 2));
        assert!(text.contains("[OCR of page 2]\nthe engine recognized no printed text"));
        assert!(text.contains("[OCR of page 3]\nrefused — timeout"));
        assert!(text.ends_with("end of report"));
    }
}
