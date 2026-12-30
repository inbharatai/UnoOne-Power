//! No HTTP or desktop dependencies. Tests use only byte buffers and a local temp file.
use std::io::{Read, Seek, Write};
use std::net::IpAddr;
use std::path::Path;
pub(crate) const LIMIT: usize = 2 * 1024 * 1024;

// Deliberately IPv4 only. Reject special-purpose ranges including shared, link-local,
// documentation, benchmarking, multicast and the Azure platform virtual address.
pub(crate) fn public(ip: IpAddr) -> bool {
    let IpAddr::V4(ip) = ip else { return false };
    !matches!(
        ip.octets(),
        [0 | 10 | 127 | 224..=255, ..]
            | [100, 64..=127, ..]
            | [169, 254, ..]
            | [172, 16..=31, ..]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, ..]
            | [198, 18 | 19, ..]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
            | [168, 63, 129, 16]
    )
}

pub(crate) fn source(raw: &str) -> Option<&str> {
    if raw.len() > 2048 {
        return None;
    }
    let (host, path) = raw.strip_prefix("https://")?.split_once('/')?;
    let tld = host.rsplit('.').next()?;
    if host.len() > 253
        || !host.contains('.')
        || tld.len() < 2
        || !tld.bytes().all(|b| b.is_ascii_lowercase())
        || matches!(
            tld,
            "localhost"
                | "local"
                | "internal"
                | "home"
                | "arpa"
                | "lan"
                | "onion"
                | "invalid"
                | "test"
                | "example"
        )
        || !host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        || media(raw).is_none()
        || !path.split('/').all(|s| {
            !matches!(s, "" | "." | "..")
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_~".contains(&b))
        })
    {
        return None;
    }
    Some(host)
}

/// Structured UTF-8 exports are saved as inert .txt documents; no shell
/// association, spreadsheet or rendering engine receives untrusted content.
pub(crate) fn media(url: &str) -> Option<&'static str> {
    Some(match url.rsplit_once('.')?.1 {
        "txt" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" => "application/json",
        _ => return None,
    })
}
pub(crate) fn compatible(url: &str, advertised: &str) -> bool {
    let Some(want) = media(url) else { return false };
    let mut parts = advertised.split(';').map(str::trim);
    let Some(kind) = parts.next() else {
        return false;
    };
    (kind.eq_ignore_ascii_case(want) || kind.eq_ignore_ascii_case("text/plain"))
        && parts.all(|p| {
            matches!(
                p.to_ascii_lowercase().as_str(),
                "charset=utf-8" | "charset=us-ascii" | "charset=\"utf-8\""
            )
        })
}
pub(crate) fn alias(s: &str) -> bool {
    (1..=54).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
pub(crate) fn push(bytes: &mut Vec<u8>, chunk: &[u8]) -> Result<(), &'static str> {
    if chunk.len() > LIMIT.saturating_sub(bytes.len()) {
        return Err("File exceeds 2 MiB");
    }
    bytes.extend_from_slice(chunk);
    Ok(())
}
pub(crate) fn valid(bytes: &[u8], length: Option<u64>) -> bool {
    !bytes.is_empty()
        && bytes.len() <= LIMIT
        && length.is_none_or(|n| n == bytes.len() as u64)
        && std::str::from_utf8(bytes).is_ok_and(|s| {
            !s.chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        })
}

// The broker's write_bytes_atomic replaces existing files. For this one fixed
// leaf use exclusive creation instead, and verify via the same handle. Never
// unlink a path on failure: it may no longer identify the file we created.
pub(crate) fn save(path: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    use std::fs::OpenOptions;
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    let mut file = opts
        .open(path)
        .map_err(|_| "Cannot create new file; check permissions or collision")?;
    let error = "Write or verification failed; a partial .txt may remain";
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .and_then(|_| file.rewind())
        .map_err(|_| error)?;
    let mut copy = Vec::new();
    file.take((LIMIT + 1) as u64)
        .read_to_end(&mut copy)
        .map_err(|_| error)?;
    if copy != bytes {
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        for ip in [
            "127.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "169.254.169.254",
            "10.0.0.1",
            "192.168.1.1",
            "100.64.0.1",
            "172.31.1.1",
            "198.18.1.1",
            "224.0.0.1",
            "0.0.0.0",
            "203.0.113.1",
            "168.63.129.16",
        ] {
            assert!(!public(ip.parse().unwrap()));
        }
        assert!(public("1.1.1.1".parse().unwrap()));
    }
    #[test]
    fn exact_source() {
        assert_eq!(
            source("https://example.org/books/a.txt"),
            Some("example.org")
        );
        for raw in [
            "http://example.org/a.txt",
            "https://a.local/a.txt",
            "https://u:p@example.org/a.txt",
            "https://example.org:445/a.txt",
            "https://127.0.0.1/a.txt",
            "https://example.org/../a.txt",
            "https://example.org/a.exe",
            "https://example.org/a?b.txt",
            "https://example.org/a#b.txt",
            "https://example.org/%00.txt",
        ] {
            assert_eq!(source(raw), None);
        }
    }
    #[test]
    fn bounded_stream() {
        let mut b = Vec::new();
        push(&mut b, b"abc").unwrap();
        assert!(valid(&b, Some(3)));
        assert!(!valid(&b, Some(8)));
        assert!(!valid(b"\0", None));
        assert!(!valid(&[255], None));
        assert!(!valid(&[], None));
        push(&mut b, &vec![65; LIMIT - 3]).unwrap();
        assert!(valid(&b, None));
        assert!(push(&mut b, b"a").is_err());
        assert_eq!(b.len(), LIMIT);
    }
    #[test]
    fn no_overwrite() {
        let p = std::env::temp_dir().join(format!("orbit-{}-test.txt", std::process::id()));
        save(&p, b"first").unwrap();
        assert!(save(&p, b"second").is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"first");
        std::fs::remove_file(p).unwrap();
    }
}

#[test]
fn export_as_inert_text_only() {
    for (ext, mime) in [
        ("csv", "text/csv"),
        ("tsv", "text/tab-separated-values"),
        ("md", "text/markdown"),
        ("json", "application/json"),
    ] {
        let u = format!("https://data.example.org/pub/list.{ext}");
        assert_eq!(source(&u), Some("data.example.org"));
        assert!(compatible(&u, mime));
        assert!(!compatible(&u, "text/html"));
        assert!(!compatible(&u, "application/octet-stream"));
    }
    assert!(alias("plan_22"));
    for s in [
        "",
        "../note",
        "invoice.exe",
        "notes:html",
        "-bad",
        "a/b",
        "a\\b",
    ] {
        assert!(!alias(s));
    }
}
