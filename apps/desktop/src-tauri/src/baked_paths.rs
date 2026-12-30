//! Guard against environment-blinding literals (weakness fixed 2026-10-20).
//!
//! This engagement's worst escape class is a gate that tests an absolute path
//! baked into the product: the speech runtime probed a staging-time
//! `D:/UNOONE/...` model root and silently vetoed working inference on any
//! machine whose vault lives elsewhere (live-caught and fixed the same day,
//! see bharat_audio.rs). A baked path in OUR source is the same failure
//! waiting to happen again — it works on the author's machine and fails
//! everywhere else, and every existing test still passes because the tests
//! run on the author's machine too.
//!
//! The guard: product code (declared before any `#[cfg(test)]` block in a
//! file) must not contain drive-letter path literals like `C:/` or `D:\`.
//! Roots are resolved from configuration, the OS (app-data, temp), or the
//! environment — never from a source literal. Line-leading comment lines are
//! skipped (they are documentation, and historical documents legitimately
//! quote affected paths); a line can also carry an explicit
//! `UNOONE-PATH-ALLOWED` marker when a literal is genuinely required.

/// The detector. Product code never calls it at runtime; it is exercised by
/// the structural guard test below, which sweeps the whole crate source
/// tree on every test run (the class must not re-introduce silently).
#[cfg(test)]
pub fn violations_in(source: &str) -> Vec<String> {
    let product = match source.find("#[cfg(test)]") {
        Some(idx) => &source[..idx],
        None => source,
    };
    let mut out = Vec::new();
    for (lineno, line) in product.lines().enumerate() {
        let trimmed = line.trim_start();
        // Documentation lines legitimately quote historical affected paths.
        if trimmed.starts_with("//") || trimmed.contains("UNOONE-PATH-ALLOWED") {
            continue;
        }
        let bytes = line.as_bytes();
        // A drive-letter literal is `<letter> ':' <slash-or-backslash>` at a
        // token boundary — this keeps "https://" and identifiers like
        // "HKCU\" from matching without any regex dependency.
        if bytes.len() < 3 {
            continue;
        }
        let mut i = 1;
        while i + 2 < bytes.len() {
            let letter_ok = bytes[i].is_ascii_alphabetic()
                && bytes[i + 1] == b':'
                && (bytes[i + 2] == b'/' || bytes[i + 2] == b'\\');
            let boundary_ok = !(bytes[i - 1].is_ascii_alphanumeric()
                || bytes[i - 1] == b'_'
                || bytes[i - 1] == b'-'
                || bytes[i - 1] == b'.');
            if letter_ok && boundary_ok {
                let start = i.saturating_sub(12);
                let end = (i + 34).min(line.len());
                let around = if line.is_char_boundary(start) && line.is_char_boundary(end) {
                    line.get(start..end).unwrap_or(line)
                } else {
                    line
                };
                out.push(format!(
                    "src line {}: drive-letter literal ...{}...",
                    lineno + 1,
                    around.trim()
                ));
            }
            i += 1;
        }
    }
    out
}

/// Walk the crate's own `src` tree and fail the gate on any product-line
/// drive-letter literal. This is the structural version of the sweep that
/// found the speech fixed-root bug: the class can no longer be re-introduced
/// silently.
#[cfg(test)]
mod tests {
    use super::violations_in;
    use std::path::PathBuf;

    #[test]
    fn detector_flags_baked_roots() {
        let src = "fn go() { let p = Path::new(\"D:/UNOONE/models\"); }\n";
        assert!(violations_in(src).len() == 1, "must flag the baked root");
        // Same literal below the test marker or on a comment line is fine.
        assert!(violations_in("#[cfg(test)]\nmod t { static P: &str = \"D:/x\"; }").is_empty());
        assert!(violations_in("// historical note: D:/UNOONE is affected\nfn ok() {}").is_empty());
        // The marker must sit on the offending line, not a nearby comment.
        assert!(violations_in("let p = \"E:/fixture\"; // UNOONE-PATH-ALLOWED").is_empty());
        assert!(!violations_in("// UNOONE-PATH-ALLOWED\nlet p = \"E:/fixture\";").is_empty());
        // URLs and multi-letter identifiers must not match.
        assert!(violations_in("let url = \"https://example.com/a\";").is_empty());
        assert!(violations_in("let hive = \"HKCU\\\\Software\";").is_empty());
    }

    #[test]
    fn no_baked_drive_letter_roots_in_product_sources() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![manifest_dir.clone()];
        let mut scanned = 0usize;
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()));
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let text = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
                // This guard's own source and tests are scanned like any other.
                let violations = violations_in(&text);
                assert!(
                    violations.is_empty(),
                    "baked drive-letter literal(s) in {} — resolve roots from config/env/OS \
                     instead, or justify the line with a UNOONE-PATH-ALLOWED marker:\n  {}\n\
                     (this class exists: the speech runtime's baked staging root vetoed \
                     working inference on every moved vault — see bharat_audio.rs)",
                    path.display(),
                    violations.join("\n  ")
                );
                scanned += 1;
            }
        }
        assert!(
            scanned > 10,
            "scan must cover the real source tree, got {scanned}"
        );
    }
}
