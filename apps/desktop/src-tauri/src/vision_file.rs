//! Hold one permit across read, OCR and inference. A timed-out blocking call
//! retains its own Arc, so it cannot be followed by an unbounded worker queue.
use std::{
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc,
    },
    time::Instant,
};
static BUSY: AtomicBool = AtomicBool::new(false);
pub(super) struct Active;
impl Drop for Active {
    fn drop(&mut self) {
        BUSY.store(false, SeqCst);
    }
}
pub(super) fn enter() -> Result<Arc<Active>, String> {
    BUSY.compare_exchange(false, true, SeqCst, SeqCst)
        .map(|_| Arc::new(Active))
        .map_err(|_| {
            "The previous image request is still finishing. Chat remains available.".into()
        })
}
const MAX: u64 = 20 * 1024 * 1024;
pub(super) fn read(path: &Path, end: Instant, _guard: Arc<Active>) -> Result<Vec<u8>, String> {
    if Instant::now() >= end || !path.is_absolute() {
        return Err("Image path unavailable or deadline expired".into());
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_)))
        {
            return Err("Choose an image on a local drive".into());
        }
        crate::local_install::checked_path(path)?;
    }
    let meta = std::fs::symlink_metadata(path).map_err(|_| "Cannot open image")?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX {
        return Err("Choose a regular image file up to 20 MiB".into());
    }
    if Instant::now() >= end {
        return Err("Image deadline expired".into());
    }
    let file = std::fs::File::open(path).map_err(|_| "Cannot open image")?;
    let data = read_until(file, meta.len() as usize, end)?;
    let known = data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(&[0xff, 0xd8, 0xff])
        || data.starts_with(b"GIF87a")
        || data.starts_with(b"GIF89a")
        || data.starts_with(b"BM")
        || (data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP"));
    if !known {
        return Err("Choose a PNG, JPEG, GIF, WebP or BMP image".into());
    }
    Ok(data)
}
#[test]
fn late_worker_retains_permit_and_invalid_input_is_never_forwarded() {
    use std::time::Duration;
    let root = std::env::temp_dir().join(format!("gate-vision-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("test.png");
    let deadline = Instant::now() + Duration::from_secs(10);
    let permit = enter().unwrap();
    let worker = permit.clone();
    drop(permit);
    assert!(enter().is_err());
    std::fs::write(&path, b"not an image").unwrap();
    assert!(read(&path, deadline, worker).is_err());
    std::fs::write(&path, b"\x89PNG\r\n\x1a\nfixture").unwrap();
    assert!(read(&path, Instant::now(), enter().unwrap()).is_err());
    assert!(read(&path, deadline, enter().unwrap()).is_ok());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(MAX + 1)
        .unwrap();
    assert!(read(&path, deadline, enter().unwrap()).is_err());
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

// A blocking OS read cannot be interrupted, but a slow file must not keep
// the only permit through the rest of a 20 MiB read after caller timeout.
fn read_until(mut file: impl Read, expected: usize, end: Instant) -> Result<Vec<u8>, String> {
    let mut data = Vec::new();
    let mut chunk = [0; 32 * 1024];
    while Instant::now() < end {
        match file.read(&mut chunk) {
            Ok(0) if data.len() == expected && Instant::now() < end => return Ok(data),
            Ok(0) => break,
            Ok(n) if n <= expected - data.len() => data.extend_from_slice(&chunk[..n]),
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err("Image read failed".into()),
        }
    }
    Err("Image changed or deadline expired".into())
}

#[test]
fn slow_read_stops_before_another_blocking_call() {
    use std::time::Duration;
    struct Slow;
    impl Read for Slow {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::thread::sleep(Duration::from_millis(10));
            buf[0] = 1;
            Ok(1)
        }
    }
    let mut slow = Slow.take(2);
    assert!(read_until(&mut slow, 2, Instant::now() + Duration::from_millis(5)).is_err());
    assert!(slow.limit() >= 1, "issued a second read after expiry");
    let end = Instant::now() + Duration::from_secs(1);
    assert!(read_until(&b"ab"[..], 1, end).is_err());
    assert!(read_until(&b"a"[..], 2, end).is_err());
    assert_eq!(read_until(&b"ab"[..], 2, end).unwrap(), b"ab");
}
