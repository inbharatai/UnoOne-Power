// Boot waterfall tracing (2026-10-02): a slow launch must be attributable to
// the exact step, not guessed at. Every long step of the boot chain appends
// one line — elapsed ms since first mark plus the step name — to
// %TEMP%\unoone-logs\boot-trace.log. The file is truncated at each process
// start, so the trace on disk always describes the most recent launch.
//
// Marks are fire-and-forget: a failed write is ignored (the trace is a
// diagnostic, never a dependency), and each mark costs one small append.

use std::io::Write;
use std::sync::OnceLock;
use std::time::Instant;

static EPOCH: OnceLock<Instant> = OnceLock::new();

fn trace_path() -> std::path::PathBuf {
    if cfg!(test) {
        // Live-caught 2026-11-11: test binaries share this crate's marks, so
        // a cargo-test run TRUNCATED the live waterfall and wrote
        // test-manifest failure marks into it — nearly misdirecting a
        // launcher-wedge diagnosis with a phantom owner run. A test process
        // must never touch the live file: redirect to a per-process scratch
        // file (marks stay fully exercised, the live waterfall stays honest).
        return std::env::temp_dir()
            .join("unoone-logs")
            .join(format!("boot-trace.test-{}.log", std::process::id()));
    }
    std::env::temp_dir()
        .join("unoone-logs")
        .join("boot-trace.log")
}

/// Append a boot-step mark. The first mark in a process truncates the file so
/// stale lines from a previous launch never contaminate the waterfall.
pub fn mark(stage: &str) {
    mark_detail(stage, "");
}

/// Append a boot-step mark with a detail suffix (branch taken, counts, sizes).
pub fn mark_detail(stage: &str, detail: &str) {
    let path = trace_path();
    // Only the winning initializer can truncate the trace. Previously two
    // simultaneous first marks could erase each other's evidence.
    let epoch = EPOCH.get_or_init(|| {
        let begin = Instant::now();
        let _ = std::fs::create_dir_all(path.parent().unwrap_or(path.as_path()));
        let _ = std::fs::write(
            &path,
            format!(
                "# boot trace pid={} started={}\n",
                std::process::id(),
                chrono::Utc::now().to_rfc3339()
            ),
        );
        begin
    });
    let ms = epoch.elapsed().as_millis();
    let line = if detail.is_empty() {
        format!("{ms:>7}ms {stage}\n")
    } else {
        format!("{ms:>7}ms {stage} | {detail}\n")
    };
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Mark at entry and (via Drop) at exit, so a step that hangs shows up as
/// "begin" with no matching "end" — the gap in the trace names the blocker.
pub fn step(stage: &'static str) -> StepGuard {
    mark(stage);
    StepGuard { stage }
}

pub struct StepGuard {
    stage: &'static str,
}

impl Drop for StepGuard {
    fn drop(&mut self) {
        mark(&format!("done: {}", self.stage));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn simultaneous_first_marks_survive() {
        let gate = std::sync::Barrier::new(12);
        std::thread::scope(|scope| {
            for n in 0..12 {
                let gate = &gate;
                scope.spawn(move || {
                    gate.wait();
                    super::mark(&format!("test:first-{n}-mark"));
                });
            }
        });
        let log = std::fs::read_to_string(super::trace_path()).unwrap();
        for n in 0..12 {
            assert!(log.contains(&format!("test:first-{n}-mark")));
        }
    }
}
