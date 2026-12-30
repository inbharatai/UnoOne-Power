/// Wait for an already-spawned legacy voice subprocess with a hard deadline,
/// draining its pipes in threads so a full stdout pipe can never wedge it.
pub(crate) fn wait_child_with_deadline(
    child: std::process::Child,
    deadline: std::time::Duration,
) -> Result<std::process::Output, String> {
    voice_exchange(child, deadline, None)
}
pub(crate) fn voice_exchange(
    mut child: std::process::Child,
    deadline: std::time::Duration,
    input: Option<Vec<u8>>,
) -> Result<std::process::Output, String> {
    use std::io::{Read, Write};
    let start = std::time::Instant::now();
    fn drain<R: Read>(p: Option<R>) -> std::io::Result<Vec<u8>> {
        let mut out = Vec::new();
        if let Some(mut reader) = p {
            (&mut reader).take(65536).read_to_end(&mut out)?;
            std::io::copy(&mut reader, &mut std::io::sink())?;
        }
        Ok(out)
    }
    let a = child.stdout.take();
    let b = child.stderr.take();
    let stdin = child.stdin.take();
    let stdout = std::thread::spawn(move || drain(a));
    let stderr = std::thread::spawn(move || drain(b));
    let writer = std::thread::spawn(move || match (stdin, input) {
        (Some(mut pipe), Some(data)) => pipe.write_all(&data).is_ok(),
        (_, None) => true,
        _ => false,
    });
    loop {
        if start.elapsed() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("local helper process exceeded its deadline and was stopped".into());
        }
        match child.try_wait() {
            Ok(Some(status))
                if stdout.is_finished() && stderr.is_finished() && writer.is_finished() =>
            {
                if !writer.join().unwrap_or(false) {
                    return Err("local helper input incomplete".into());
                }
                let read = |r: std::thread::JoinHandle<std::io::Result<Vec<u8>>>| {
                    r.join()
                        .ok()
                        .and_then(Result::ok)
                        .ok_or_else(|| String::from("incomplete local helper output"))
                };
                return Ok(std::process::Output {
                    status,
                    stdout: read(stdout)?,
                    stderr: read(stderr)?,
                });
            }
            Ok(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("local helper process failed: {e}"));
            }
        }
    }
}
