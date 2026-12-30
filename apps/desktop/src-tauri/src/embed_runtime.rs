#![allow(dead_code)]
// The resident embedding service — EmbeddingGemma-2 (270M text module,
// CPU-only) as a permanent, model-independent lane. This process has its
// own binary, its own port, its own runtime directory
// (RUNTIMES/<OS>/EMBED) and owns NOTHING of the chat model lifecycle:
// loading, offloading, switching or even deleting a chat model never
// touches it. Its absence degrades recall honestly to lexical (the
// semantic lane reports service_up:false); its presence is invisible to
// the chat server (separate process, separate VRAM, 2 CPU threads).
//
// Containment follows the ModelManager discipline: the child is bound to
// a Windows job object (KILL_ON_JOB_CLOSE) so a silenced app drop can
// never leave a server behind, and an explicit shutdown hook reaps it
// on a clean exit. Env overrides (UNOONE_EMBED_SERVER_EXE / _MODEL /
// _PORT) let the qualification harness attach to a scratch server
// WITHOUT installing anything in the live tree.

use crate::embed_client::EmbedClient;
use std::sync::atomic::Ordering::SeqCst;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use tauri::Manager;

// Budget, not a claim about RSS: weights + CPU graph/batch scratch. Keep
// SmartDeploy's normal OS reserve intact and do not count GPU offload.
const EMBED_BUDGET: u64 = 1 << 30;
fn fits(available: Option<f64>, commit: Option<u64>, require_commit: bool, budget: u64) -> bool {
    let need = crate::provisioning::LOCAL_AVAILABLE_RESERVE_BYTES.saturating_add(budget);
    available.is_some_and(|gib| gib.is_finite() && gib * 1073741824.0 >= need as f64)
        && commit.map_or(!require_commit, |bytes| bytes >= need)
}
fn headroom(budget: u64) -> bool {
    fits(
        crate::llama::available_memory().ok().map(|(_, free)| free),
        crate::llama::available_commit_bytes(),
        cfg!(windows),
        budget,
    )
}

#[cfg(windows)]
use crate::llama::ModelJobTree;
#[cfg(not(windows))]
struct ModelJobTree;

const EMBED_EXE_NAME: &str = "unoone-embed-server.exe";
const EMBED_MODEL_NAME: &str = "embeddinggemma-2-270m-Q8_0.gguf";
/// The embed server is small but not free to thrash: at most one spawn
/// automatic attempt per target per cooldown even if the exe is missing or crashing.
const SPAWN_COOLDOWN_MS: u64 = 30_000;
const SPAWN_HEALTH_TRIES: usize = 40;
const SPAWN_HEALTH_WAIT_MS: u64 = 500;

pub struct EmbedRuntime {
    inner: std::sync::Mutex<RuntimeInner>,
    starting: std::sync::Mutex<()>,
    generation: std::sync::atomic::AtomicU64,
}

// Managed paths include the verified candidate digest in their parent
// directory. The Arc allocation is a distinct ticket on every new launch,
// even if the same port, paths and OS pid are subsequently recycled.
#[derive(Debug, PartialEq, Eq)]
struct Target {
    root: PathBuf,
    managed: bool,
    exe: PathBuf,
    model: PathBuf,
}
impl Target {
    fn resolve(root: &str, pair: Option<&crate::activation::Pair>) -> Option<Self> {
        let (exe, model) = match pair {
            Some(p) => (p.launcher.clone(), p.embedding.clone()),
            None => resolve_runtime_paths(Some(root))?,
        };
        Some(Self {
            root: root.into(),
            managed: pair.is_some(),
            exe,
            model,
        })
    }
}

struct RuntimeInner {
    child: Option<std::process::Child>,
    job: Option<ModelJobTree>,
    port: Option<u16>,
    published: Option<Arc<Target>>,
    attempt: Option<(Arc<Target>, Instant)>,
}

impl Default for EmbedRuntime {
    fn default() -> Self {
        Self {
            starting: Default::default(),
            generation: Default::default(),
            inner: std::sync::Mutex::new(RuntimeInner {
                child: None,
                job: None,
                port: None,
                published: None,
                attempt: None,
            }),
        }
    }
}

static EMBED_RUNTIME: std::sync::OnceLock<EmbedRuntime> = std::sync::OnceLock::new();

fn runtime() -> &'static EmbedRuntime {
    EMBED_RUNTIME.get_or_init(EmbedRuntime::default)
}

/// Resolve the install-site embed runtime directory (a NEW leaf under the
/// chat backends ladder — it never collides with the CPU/CUDA/VULKAN model
/// runtime images).
pub fn embed_runtime_dir(vault_root: &str) -> std::path::PathBuf {
    let os_dir = if cfg!(target_os = "windows") {
        "WINDOWS"
    } else if cfg!(target_os = "macos") {
        "MACOS"
    } else {
        "LINUX"
    };
    std::path::PathBuf::from(vault_root)
        .join("RUNTIMES")
        .join(os_dir)
        .join("EMBED")
}

/// Find a free localhost port (the embed server picks its own at spawn;
/// llama.rs's find_free_port is a ModelManager private).
fn find_free_port() -> Option<u16> {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

impl RuntimeInner {
    fn reap(&mut self) -> bool {
        self.port = None;
        self.published = None;
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            if child.wait().is_err() {
                // Keep ownership and refuse a second launch until exit is known.
                return false;
            }
        }
        self.child = None;
        self.job = None;
        true
    }
    fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

impl EmbedRuntime {
    // Blocking-worker only. Never run a hash, health request or sleep under
    // the Vault mutex. A warming child is owned immediately but unpublished.
    fn ensure_service(
        &self,
        app: &tauri::AppHandle,
        root: &str,
        current: impl Fn() -> bool,
        setup: bool,
    ) -> Option<u16> {
        let epoch = self.generation.load(SeqCst);
        let valid = || self.generation.load(SeqCst) == epoch && current();
        if !valid() {
            return None;
        }
        // Only explicit setup waits and may retry a failed automatic warm
        // immediately. It must resolve its own target after any contention.
        let deadline = Instant::now() + std::time::Duration::from_secs(180);
        let _start = loop {
            match self.starting.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::WouldBlock)
                    if setup && valid() && Instant::now() < deadline =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(250))
                }
                _ => return None,
            }
        };
        if !valid() {
            return None;
        }
        // Keep the validated bundle handles through spawn and smoke.
        let managed = crate::activation::open(Path::new(root)).ok()?;
        if setup && managed.is_none() {
            return None;
        }
        if std::env::var_os(crate::embed_client::ENV_EMBED_PORT).is_some() {
            return if managed.is_none() {
                peek_embed_service().filter(|_| valid())
            } else {
                None
            };
        }
        // A background warm can wait behind a chat switch. Validate the
        // primary again after each wait, including before child publication.
        let manager = app.state::<crate::llama::ModelManagerState>();
        let primary = match &managed {
            Some(pair) => Some(manager.resident_pair(pair)?),
            None => None,
        };
        let still_current = valid;
        let valid = || {
            still_current()
                && match (&managed, &primary) {
                    (Some(pair), Some((epoch, ticket))) => manager
                        .resident_pair(pair)
                        .is_some_and(|(now, live)| now == *epoch && ticket.ptr_eq(&live)),
                    (None, None) => true,
                    _ => false,
                }
        };
        let target = Arc::new(Target::resolve(root, managed.as_ref())?);
        let exe = &target.exe;
        let model = &target.model;
        if !valid() {
            return None;
        }
        if let Some(port) = self.healthy(Some(&target)) {
            return valid().then_some(port);
        }
        {
            let mut inner = self.inner.lock().ok()?;
            if !valid() {
                return None;
            }
            let cooling = inner.attempt.as_ref().is_some_and(|(last, time)| {
                last == &target && time.elapsed().as_millis() < u128::from(SPAWN_COOLDOWN_MS)
            });
            if !setup && cooling {
                return None;
            }
            // Never overlap a replacement with a stale or wedged child.
            // Reclaim its budget before measuring memory for the new load.
            if !inner.reap() {
                return None;
            }
        }
        let Some(pin) = option_env!("UNOONE_EMBED_EXE_SHA256") else {
            crate::boot_trace::mark("embedding unavailable: missing executable build pin");
            return None;
        };
        // Chat loads/SmartVM/training transitions own the writer. Wait only
        // on a dedicated worker, never in recall; remeasure after contention.
        let gate = app
            .state::<crate::llama::ModelManagerState>()
            .smartvm_activity_gate();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let _lease = loop {
            if !valid() {
                return None;
            }
            if let Ok(lease) = gate.clone().try_read_owned() {
                break lease;
            }
            if std::time::Instant::now() >= deadline {
                crate::boot_trace::mark("embedding deferred: model transition");
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        };
        if crate::llama::training_defer_reason().is_some() || !headroom(EMBED_BUDGET) {
            crate::boot_trace::mark("embedding deferred: workload or memory headroom");
            return None;
        }
        // Refuse links and Windows reparse points in every component. On
        // Windows retain read-only sharing through hash, spawn and smoke.
        crate::local_install::checked_path(exe).ok()?;
        crate::local_install::checked_path(model).ok()?;
        #[cfg(windows)]
        let _pins = {
            use std::os::windows::fs::OpenOptionsExt;
            let mut options = std::fs::OpenOptions::new();
            options.read(true).share_mode(1); // FILE_SHARE_READ only
            (options.open(exe).ok()?, options.open(model).ok()?)
        };
        // Never let a verified digest sit across the transition wait.
        if !matches_digest(exe, pin)
            || !valid()
            || !matches_digest(
                model,
                "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135",
            )
        {
            crate::boot_trace::mark("embedding unavailable: verification failed or cancelled");
            return None;
        }
        if !valid() || !headroom(EMBED_BUDGET) {
            return None;
        }
        let port = find_free_port()?;
        let mut command = std::process::Command::new(exe);
        if managed.is_some() {
            crate::activation::isolate_child(&mut command);
        }
        command.current_dir(exe.parent()?);
        command.args(build_embed_spawn_args(model, port));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // Serialize spawn/registration with shutdown, not with HTTP. No
        // child can escape teardown between command.spawn and publication.
        let mut inner = self.inner.lock().ok()?;
        if !valid() {
            return None;
        }
        inner.attempt = Some((target.clone(), Instant::now()));
        let spawn = command.spawn();
        let child = match spawn {
            Ok(child) => child,
            Err(_) => {
                crate::boot_trace::mark("embedding unavailable: spawn failed");
                return None;
            }
        };
        // Job-bound BEFORE any wait: a parent crash reaps the child (Windows
        // KILL_ON_JOB_CLOSE), matching the ModelManager containment.
        #[cfg(windows)]
        let job = match ModelJobTree::attach(&child) {
            Ok(job) => Some(job),
            Err(_) => {
                inner.child = Some(child);
                inner.reap();
                return None;
            }
        };
        #[cfg(not(windows))]
        let job = None;
        inner.child = Some(child);
        inner.job = job;
        drop(inner);
        for _ in 0..SPAWN_HEALTH_TRIES {
            std::thread::sleep(std::time::Duration::from_millis(SPAWN_HEALTH_WAIT_MS));
            if !valid() || !self.inner.lock().unwrap_or_else(|e| e.into_inner()).alive() {
                break;
            }
            if !EmbedClient::new(port).health(400) {
                continue;
            }
            // A 200 alone never publishes a port. Don't retry a failing
            // inference 40 times while holding the shared admission lease.
            if !probe(port) || !headroom(0) {
                break;
            }
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !valid() || !inner.alive() {
                break;
            }
            inner.published = Some(target);
            inner.port = Some(port);
            drop(inner);
            crate::boot_trace::mark("embedding ready: CPU 768D smoke passed");
            return Some(port);
        }
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.reap();
            if !valid() {
                inner.attempt = None;
            }
        }
        crate::boot_trace::mark("embedding unavailable: smoke, reserve or session check failed");
        None
    }
    fn healthy(&self, expected: Option<&Target>) -> Option<u16> {
        let mut inner = if expected.is_some() {
            self.inner.lock().ok()?
        } else {
            self.inner.try_lock().ok()?
        };
        let port = inner.port?;
        let ticket = inner.published.clone()?;
        if expected.is_some_and(|t| t != ticket.as_ref()) || !inner.alive() {
            return None;
        }
        drop(inner);
        if !EmbedClient::new(port).health(400) {
            return None;
        }
        let mut inner = if expected.is_some() {
            self.inner.lock().ok()?
        } else {
            self.inner.try_lock().ok()?
        };
        (inner.port == Some(port)
            && inner
                .published
                .as_ref()
                .is_some_and(|p| Arc::ptr_eq(p, &ticket))
            && inner.alive())
        .then_some(port)
    }
    pub fn shutdown(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.generation.fetch_add(1, SeqCst);
        inner.reap();
        inner.attempt = None;
    }
}

pub(crate) fn ensure_embed_server(
    app: &tauri::AppHandle,
    root: &str,
    current: impl Fn() -> bool,
) -> Option<u16> {
    runtime().ensure_service(app, root, current, false)
}

/// Explicit managed repair on a blocking worker. Never accept an unrelated
/// unlock warm-up as proof of setup success.
pub(crate) fn ensure_for_setup(
    app: &tauri::AppHandle,
    root: &str,
    current: impl Fn() -> bool,
) -> Option<u16> {
    runtime().ensure_service(app, root, current, true)
}

/// Blocking worker only: re-open the current selection before checking the
/// exact smoke-passed publication. No environment-attached port qualifies.
pub fn ready_for(root: &str) -> bool {
    ready_for_target(root, None)
}
pub(crate) fn ready_for_pair(root: &str, model: &Path) -> bool {
    ready_for_target(root, Some(model))
}
fn ready_for_target(root: &str, model: Option<&Path>) -> bool {
    if std::env::var_os(crate::embed_client::ENV_EMBED_PORT).is_some() {
        return false;
    }
    let Some(ticket) = runtime()
        .inner
        .lock()
        .ok()
        .and_then(|i| i.published.clone())
    else {
        return false;
    };
    if ticket.root != Path::new(root)
        || model.is_some_and(|p| !ticket.managed || p != ticket.model.as_path())
    {
        return false;
    }
    let Ok(managed) = crate::activation::open(Path::new(root)) else {
        return false;
    };
    let Some(target) = Target::resolve(root, managed.as_ref()) else {
        return false;
    };
    runtime().healthy(Some(&target)).is_some()
        && runtime().inner.lock().is_ok_and(|mut i| {
            i.published
                .as_ref()
                .is_some_and(|live| Arc::ptr_eq(&ticket, live))
                && i.alive()
        })
}

/// A sweep that races the ordinary unlock warm-up can wait for its
/// single-flight owner; recall and the UI never use this waiting path.
pub(crate) fn wait_for_warm(current: impl Fn() -> bool) -> Option<u16> {
    for _ in 0..720 {
        if !current() {
            return None;
        }
        if runtime().starting.try_lock().is_ok() {
            return peek_embed_service();
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    None
}

/// Fast, non-spawning availability check for hot paths (assistant memory
/// search wiring): an env-attached port or our own already-spawned child is
/// reported when healthy; a stopped service yields None WITHOUT forcing a
/// spawn — the caller degrades, it never warms up inside a search.
pub fn peek_embed_service() -> Option<u16> {
    if std::env::var_os(crate::embed_client::ENV_EMBED_PORT).is_some() {
        if !cfg!(debug_assertions) {
            return None;
        }
        let port = std::env::var(crate::embed_client::ENV_EMBED_PORT)
            .ok()?
            .parse::<u16>()
            .ok()?;
        return probe(port).then_some(port);
    }
    runtime().healthy(None)
}

/// Clean-exit reap (main.rs exit hook).
pub fn shutdown_embed_runtime() {
    runtime().shutdown();
}

/// Spawn arguments the qualification harness and tests can inspect without
/// spawning. Pooling mean + embeddings endpoint + CPU-only sizing.
/// Physical batch: a clipped turn (≤1500 chars/side) can still reach
/// ~3000+ tokens on the worst ~1 token/char multibyte text, but llama.cpp's
/// DEFAULT physical batch is only 512 — an oversized single input errors
/// with HTTP 500 unless -ub covers the real worst case. 4096 gives
/// headroom below the 8192 server context.
pub fn build_embed_spawn_args(model: &std::path::Path, port: u16) -> Vec<String> {
    let threads = if let Some(count) = model_threads_hint() {
        count.to_string()
    } else {
        "2".to_string()
    };
    vec![
        "--embeddings".to_string(),
        "--alias".into(),
        crate::embed_client::EMBED_MODEL_LABEL.into(),
        "--offline".into(),
        "--no-webui".into(),
        "--no-agent".into(),
        "-ngl".into(),
        "0".into(),
        "-np".into(),
        "1".into(),
        "--pooling".to_string(),
        "mean".to_string(),
        "-m".to_string(),
        model.display().to_string(),
        "-c".to_string(),
        "8192".to_string(),
        "-b".into(),
        "4096".into(),
        "-ub".to_string(),
        "4096".to_string(),
        "--port".to_string(),
        port.to_string(),
        "--host".to_string(),
        "127.0.0.1".to_string(),
        "--threads".to_string(),
        threads,
    ]
}

/// Thread budget: at most a third of logical CPUs (never steal the chat
/// model's latency floor); the ModelManager's parallelism pin (§13 directive
/// lineage) is not shared with this lane.
fn model_threads_hint() -> Option<usize> {
    let cores = std::thread::available_parallelism().ok()?.get();
    Some((cores / 3).clamp(1, 4))
}

fn resolve_runtime_paths(
    vault_root: Option<&str>,
) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let exe = std::env::var(crate::embed_client::ENV_EMBED_EXE).ok();
    let model = std::env::var(crate::embed_client::ENV_EMBED_MODEL).ok();
    if exe.is_none() && model.is_none() {
        let vault_root = vault_root?;
        let dir = embed_runtime_dir(vault_root);
        let exe_path = dir.join(EMBED_EXE_NAME);
        let model_path = dir.join(EMBED_MODEL_NAME);
        if exe_path.exists() && model_path.exists() {
            return Some((exe_path, model_path));
        }
        return None;
    }
    if !cfg!(debug_assertions) {
        return None;
    }
    // Overrides: any piece supplied via env must be complete (partial
    // override = misconfiguration, not a half-spawn).
    let exe_path = std::path::PathBuf::from(exe?);
    let model_path = std::path::PathBuf::from(model?);
    Some((exe_path, model_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_files_do_not_imply_same_installation_or_same_launch() {
        let a = Arc::new(Target {
            root: "vault".into(),
            managed: true,
            exe: "a.staged/server".into(),
            model: "a.staged/model".into(),
        });
        let mut b = Arc::new(Target {
            root: "other".into(),
            managed: true,
            exe: a.exe.clone(),
            model: a.model.clone(),
        });
        assert_ne!(a, b);
        Arc::get_mut(&mut b).unwrap().root = a.root.clone();
        assert_eq!(a, b);
        assert!(!Arc::ptr_eq(&a, &b));
        Arc::get_mut(&mut b).unwrap().model = "b.staged/model".into();
        assert_ne!(a, b);
    }

    #[test]
    fn reserve_is_additive_and_unknown_windows_commit_refuses() {
        let need = crate::provisioning::LOCAL_AVAILABLE_RESERVE_BYTES + EMBED_BUDGET;
        let gib = need as f64 / 1073741824.0;
        assert!(fits(Some(gib), Some(need), true, EMBED_BUDGET));
        assert!(!fits(Some(gib - 0.01), Some(need), true, EMBED_BUDGET));
        assert!(!fits(Some(gib), Some(need - 1), true, EMBED_BUDGET));
        assert!(!fits(Some(gib), None, true, EMBED_BUDGET));
        assert!(!fits(None, Some(need), false, EMBED_BUDGET));
        assert!(fits(Some(gib), None, false, EMBED_BUDGET));
    }

    #[test]
    fn spawn_args_are_cpu_only_and_bounded() {
        let args = build_embed_spawn_args(std::path::Path::new("x.gguf"), 9876);
        let joined = args.join(" ");
        assert!(joined.contains("--embeddings"));
        assert!(joined.contains("--pooling mean"));
        assert!(joined.contains("--host 127.0.0.1"));
        assert!(joined.contains("--threads"));
        assert!(joined.contains("9876"));
        assert!(args.iter().any(|a| a == "-c"));
        assert!(joined.contains("8192"));
        assert!(args.iter().any(|a| a == "-ub"));
        assert!(joined.contains("4096"));
        assert!(joined.contains("2") || joined.contains("3") || joined.contains("4"));
    }

    #[test]
    fn runtime_dir_is_a_new_leaf() {
        let dir = embed_runtime_dir("C:/UNOONE");
        let text = dir.display().to_string().replace('\\', "/");
        #[cfg(target_os = "windows")]
        assert!(text.ends_with("RUNTIMES/WINDOWS/EMBED"));
        #[cfg(not(target_os = "windows"))]
        assert!(text.ends_with("RUNTIMES/LINUX/EMBED") || text.ends_with("RUNTIMES/MACOS/EMBED"));
        assert!(!text.contains("/CUDA"));
    }

    #[test]
    fn resolution_is_none_without_install_or_overrides() {
        // No vault root, no overrides: unavailable, never a crash.
        assert!(resolve_runtime_paths(None).is_none());
    }
}

fn matches_digest(path: &std::path::Path, expected: &str) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    if expected.len() != 64
        || !std::fs::symlink_metadata(path)
            .is_ok_and(|m| m.is_file() && m.len() > 0 && m.len() <= 512 * 1024 * 1024)
    {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut hash = Sha256::new();
    let mut buf = [0; 65536];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hash.update(&buf[..n]),
            Err(_) => return false,
        }
    }
    format!("{:x}", hash.finalize()) == expected
}
fn probe(port: u16) -> bool {
    let client = EmbedClient::new(port);
    client.health(400)
        && client
            .embed_texts(&[crate::embed_client::embed_query_text(
                "local readiness measurement",
            )])
            .is_ok_and(|v| {
                v.len() == 1
                    && v[0].len() == 768
                    && v[0].iter().all(|x| x.is_finite())
                    && v[0].iter().any(|x| x.abs() > 1e-8)
            })
}
