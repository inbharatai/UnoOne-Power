//! Optional, build-pinned, local Tesseract runtime. Never search PATH.
use super::OcrTextBox;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const PIN: Option<&str> = option_env!("UNOONE_OCR_MANIFEST_SHA256");
const MANIFEST: &str = "manifest.sha256";
const EXE: &str = "tesseract.exe";
const LANGS: &[&str] = &[
    "eng", "hin", "asm", "ben", "mar", "tam", "tel", "guj", "kan", "mal", "pan", "ori", "urd",
];
const BAD: &str = "Portable OCR runtime absent, disabled or not verified";
const TSV: &str = "Invalid or oversized portable OCR output";
const IO: &str = "Portable OCR process or pipe failed";
const OUTPUT_LIMIT: usize = 2 * 1024 * 1024;
static SLOT: Mutex<()> = Mutex::new(());
type Checked<T> = Result<T, &'static str>;

fn valid_language(s: &str) -> bool {
    match s.split_once('+') {
        None => LANGS.contains(&s),
        Some((a, b)) => {
            a != b && (a == "eng" || b == "eng") && LANGS.contains(&a) && LANGS.contains(&b)
        }
    }
}

fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn assets(manifest: &str) -> Checked<BTreeMap<&str, &str>> {
    let mut files = BTreeMap::new();
    for line in manifest.lines() {
        let (hash, name) = line.split_once("  ").ok_or(BAD)?;
        let allowed = name == EXE
            || name
                .strip_suffix(".traineddata")
                .is_some_and(|l| LANGS.contains(&l))
            || (name.to_ascii_lowercase().ends_with(".dll") && name.len() > 4);
        if !allowed
            || !hex(hash)
            || files.len() >= 128
            || name.len() > 128
            || !name.as_bytes()[0].is_ascii_alphanumeric()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
            || files.keys().any(|n: &&str| n.eq_ignore_ascii_case(name))
        {
            return Err(BAD);
        }
        files.insert(name, hash);
    }
    if !files.contains_key(EXE) {
        return Err(BAD);
    }
    Ok(files)
}

fn metadata(path: &Path) -> Checked<fs::Metadata> {
    let m = fs::symlink_metadata(path).map_err(|_| BAD)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(BAD);
        } // reparse point
    }
    Ok(m)
}

// Keep read handles denying writes/deletion on Windows through process exit.
fn open(path: &Path) -> Checked<File> {
    if !metadata(path)?.is_file() {
        return Err(BAD);
    }
    let mut opts = File::options();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(1); // FILE_SHARE_READ
    }
    opts.open(path).map_err(|_| BAD)
}

struct Runtime {
    dir: PathBuf,
    language: String,
    _handles: Vec<File>,
}

// Verification, first pass and optional retry spend one wall-clock budget.
fn check_budget(start: Instant) -> Checked<()> {
    if start.elapsed() >= Duration::from_secs(15) {
        return Err("Portable OCR timed out");
    }
    Ok(())
}

#[test]
fn expired_budget_refuses_a_new_process() {
    assert_eq!(check_budget(Instant::now()), Ok(()));
    assert_eq!(
        check_budget(Instant::now() - Duration::from_secs(15)),
        Err("Portable OCR timed out")
    );
}

fn verify(selection: Option<&str>, start: Instant) -> Checked<Runtime> {
    let pin = PIN.filter(|s| cfg!(windows) && hex(s)).ok_or(BAD)?;
    let language = match selection
        .map(|s| Ok(s.to_owned()))
        .unwrap_or_else(|| std::env::var("UNOONE_OCR_LANG"))
    {
        Ok(s) if valid_language(&s) => s,
        Err(std::env::VarError::NotPresent) => "eng".to_owned(),
        _ => return Err("Unsupported portable OCR language"),
    };
    let mut dir = std::env::current_exe().map_err(|_| BAD)?;
    if !dir.is_absolute() || !dir.pop() {
        return Err(BAD);
    }
    for sub in ["RUNTIMES", "WINDOWS", "OCR"] {
        dir.push(sub);
        if !metadata(&dir)?.is_dir() {
            return Err(BAD);
        }
    }
    let mut manifest = open(&dir.join(MANIFEST))?;
    let mut raw = Vec::new();
    (&mut manifest)
        .take(32769)
        .read_to_end(&mut raw)
        .map_err(|_| BAD)?;
    if raw.len() > 32768 || format!("{:x}", Sha256::digest(&raw)) != pin {
        return Err(BAD);
    }
    let mut pending = assets(std::str::from_utf8(&raw).map_err(|_| BAD)?)?;
    for lang in language.split('+') {
        if !pending.contains_key(format!("{lang}.traineddata").as_str()) {
            return Err(BAD);
        }
    }
    let mut handles = vec![manifest];
    let mut remaining = 512 * 1024 * 1024u64;
    let mut buf = [0; 32768];
    let mut seen = false;
    for entry in fs::read_dir(&dir).map_err(|_| BAD)? {
        let entry = entry.map_err(|_| BAD)?;
        let name = entry.file_name();
        let name = name.to_str().ok_or(BAD)?;
        if name == MANIFEST && !seen {
            seen = true;
            continue;
        }
        // Open only enumerated exact filenames, never paths read from the manifest.
        let expected = pending.remove(name).ok_or(BAD)?;
        let mut file = open(&entry.path())?;
        let len = file.metadata().map_err(|_| BAD)?.len();
        if len == 0 || len > 128 * 1024 * 1024 || len > remaining {
            return Err(BAD);
        }
        remaining -= len;
        let mut hash = Sha256::new();
        let mut reader = (&mut file).take(len);
        while reader.limit() > 0 {
            check_budget(start)?;
            let n = reader.read(&mut buf).map_err(|_| BAD)?;
            if n == 0 {
                return Err(BAD);
            }
            hash.update(&buf[..n]);
        }
        if format!("{:x}", hash.finalize()) != expected {
            return Err(BAD);
        }
        handles.push(file);
    }
    if !seen || !pending.is_empty() {
        return Err(BAD);
    }
    Ok(Runtime {
        dir,
        language,
        _handles: handles,
    })
}

pub(super) fn available() -> bool {
    let Ok(_slot) = SLOT.try_lock() else {
        return false;
    };
    verify(None, Instant::now()).is_ok()
}

// Only raster headers, never a Tesseract list of filenames. Cross-check TSV page size.
fn dimensions(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 26 || b.len() > 20 * 1024 * 1024 {
        return None;
    }
    let (w, h) = if b.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        (
            u32::from_be_bytes(b[16..20].try_into().ok()?),
            u32::from_be_bytes(b[20..24].try_into().ok()?),
        )
    } else if b.starts_with(b"BM") && u32::from_le_bytes(b[14..18].try_into().ok()?) >= 40 {
        (
            u32::from_le_bytes(b[18..22].try_into().ok()?),
            i32::from_le_bytes(b[22..26].try_into().ok()?).unsigned_abs(),
        )
    } else if b.starts_with(&[255, 216, 255]) {
        let mut tail = &b[2..];
        loop {
            if tail.len() < 9 || tail[0] != 255 {
                return None;
            }
            let size = u16::from_be_bytes([tail[2], tail[3]]) as usize;
            if size < 2 || size + 2 > tail.len() {
                return None;
            }
            match tail[1] {
                0xc0..=0xc2 if size >= 8 => {
                    break (
                        u16::from_be_bytes([tail[7], tail[8]]) as u32,
                        u16::from_be_bytes([tail[5], tail[6]]) as u32,
                    )
                }
                0xe0..=0xef | 0xfe | 0xdb | 0xc4 | 0xdd => tail = &tail[size + 2..],
                _ => return None,
            }
        }
    } else {
        return None;
    };
    (w > 0 && h > 0 && w <= 16384 && h <= 16384 && w * h <= 32_000_000).then_some((w, h))
}

const HEADER: &str =
    "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext";
fn parse(bytes: &[u8], size: (u32, u32), target: bool) -> Checked<Vec<OcrTextBox>> {
    if bytes.len() > OUTPUT_LIMIT {
        return Err(TSV);
    }
    let mut rows = std::str::from_utf8(bytes).map_err(|_| TSV)?.lines();
    if rows.next() != Some(HEADER) {
        return Err(TSV);
    }
    let mut page = false;
    let mut last = None;
    let mut words = Vec::new();
    let mut line_index = 0;
    for (i, row) in rows.enumerate() {
        if i >= 20000 || row.len() > 2048 {
            return Err(TSV);
        }
        let mut fields = row.split('\t');
        let mut nums = [0u32; 10];
        for n in &mut nums {
            *n = fields.next().ok_or(TSV)?.parse().map_err(|_| TSV)?;
        }
        let [level, p, block, par, line, word, x, y, w, h] = nums;
        let conf: f64 = fields.next().ok_or(TSV)?.parse().map_err(|_| TSV)?;
        let text = fields.next().unwrap_or("");
        if fields.next().is_some()
            || p != 1
            || !(1..=5).contains(&level)
            || w == 0
            || h == 0
            || x.checked_add(w).ok_or(TSV)? > size.0
            || y.checked_add(h).ok_or(TSV)? > size.1
        {
            return Err(TSV);
        }
        if level == 1 {
            if page || (x, y, w, h) != (0, 0, size.0, size.1) {
                return Err(TSV);
            }
            page = true;
        }
        if !page {
            return Err(TSV);
        }
        if level != 5 {
            if conf != -1.0 || !text.is_empty() {
                return Err(TSV);
            }
            last = None;
            continue;
        }
        if block == 0 || par == 0 || line == 0 || word == 0 || !(0.0..=100.0).contains(&conf)
            || text.len() > 1024 || text.chars().any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}')) {return Err(TSV)}
        let text = text.trim();
        if text.is_empty() || (target && conf < 80.0) {
            last = None; // never bridge a rejected word when matching phrases
            continue;
        }
        if !words.is_empty() && last != Some((block, par, line, word - 1)) {
            line_index += 1;
        }
        last = Some((block, par, line, word));
        if words.len() >= 8192 {
            return Err(TSV);
        }
        words.push(OcrTextBox {
            text: text.to_owned(),
            line_index,
            x: x as f32,
            y: y as f32,
            width: w as f32,
            height: h as f32,
        });
    }
    if !page {
        return Err(TSV);
    }
    Ok(words)
}

struct Reap(Child);
impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn run(runtime: &Runtime, image: &[u8], block: bool, start: Instant) -> Checked<Vec<u8>> {
    let mut cmd = Command::new(runtime.dir.join(EXE));
    cmd.current_dir(&runtime.dir)
        .env_clear()
        .env("OMP_THREAD_LIMIT", "1")
        .args([
            "stdin",
            "stdout",
            "--tessdata-dir",
            ".",
            "-l",
            &runtime.language,
            "--psm",
            if block { "6" } else { "3" },
            "-c",
            "tessedit_create_tsv=1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    thread::scope(|scope| {
        // Guard lives INSIDE scope so timeout closes both pipes before joins.
        check_budget(start)?;
        let mut child = Reap(cmd.spawn().map_err(|_| IO)?);

        let mut input = child.0.stdin.take().ok_or(IO)?;
        let output = child.0.stdout.take().ok_or(IO)?;
        let writer = thread::Builder::new()
            .spawn_scoped(scope, move || input.write_all(image))
            .map_err(|_| IO)?;
        let reader = thread::Builder::new()
            .spawn_scoped(scope, move || {
                let mut buf = Vec::new();
                output
                    .take(OUTPUT_LIMIT as u64 + 1)
                    .read_to_end(&mut buf)
                    .map_err(|_| IO)?;
                if buf.len() > OUTPUT_LIMIT {
                    return Err(TSV);
                }
                Ok(buf)
            })
            .map_err(|_| IO)?;
        loop {
            check_budget(start)?;
            if let Some(status) = child.0.try_wait().map_err(|_| IO)? {
                if !status.success() {
                    return Err(IO);
                }
                break;
            }
            thread::sleep(Duration::from_millis(15));
        }
        writer.join().map_err(|_| IO)?.map_err(|_| IO)?;
        reader.join().map_err(|_| IO)?
    })
}

// Read-only retry. Never resample action frames or silently switch the requested language.
// Work on small opaque static PNGs; do not reinterpret animation, transparency or orientation.
fn enlarge(image: &[u8], (w, h): (u32, u32)) -> Option<Vec<u8>> {
    if !image.starts_with(b"\x89PNG")
        || w == 0
        || h == 0
        || w > 4096
        || h > 4096
        || w * h > 1_000_000
    {
        return None;
    }
    let mut dec = png::Decoder::new_with_limits(
        image,
        png::Limits {
            bytes: 12 * 1024 * 1024,
        },
    );
    dec.set_ignore_text_chunk(true);
    dec.set_ignore_iccp_chunk(true);
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().ok()?;
    let info = reader.info();
    if (info.width, info.height) != (w, h)
        || info.animation_control.is_some()
        || info.exif_metadata.is_some()
        || info.bit_depth != png::BitDepth::Eight
    {
        return None;
    }
    let mut raw = vec![0; reader.output_buffer_size()];
    let out = reader.next_frame(&mut raw).ok()?;
    let channels = out.color_type.samples();
    let mut gray = Vec::with_capacity((w * h) as usize);
    let mut total = 0u64;
    for p in raw[..out.buffer_size()].chunks_exact(channels) {
        if channels % 2 == 0 && p[channels - 1] != 255 {
            return None;
        }
        let v = if channels < 3 {
            p[0]
        } else {
            ((77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32 + 128) >> 8) as u8
        };
        gray.push(v);
        total += u64::from(v);
    }
    if gray.len() != (w * h) as usize {
        return None;
    }
    let invert = total < 128 * gray.len() as u64;
    // Pixel-centred 2x bilinear; clamp the edge taps.
    let adjacent = |n: u32, max: u32| {
        if n % 2 == 0 {
            (n / 2).saturating_sub(1)
        } else {
            (n / 2 + 1).min(max - 1)
        }
    };
    let at = |x: u32, y: u32| gray[(y * w + x) as usize] as u16;
    let mut pixels = Vec::with_capacity((4 * w * h) as usize);
    for y in 0..2 * h {
        let b = adjacent(y, h);
        for x in 0..2 * w {
            let a = adjacent(x, w);
            let v = ((9 * at(x / 2, y / 2) + 3 * at(a, y / 2) + 3 * at(x / 2, b) + at(a, b) + 8)
                / 16) as u8;
            pixels.push(if invert { 255 - v } else { v });
        }
    }
    let mut buf = Vec::new();
    let mut enc = png::Encoder::new(&mut buf, 2 * w, 2 * h);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_compression(png::Compression::Fast);
    enc.write_header().ok()?.write_image_data(&pixels).ok()?;
    Some(buf)
}

// Compare complete, independently parsed pages, never splice in speculative words.
fn quality(tsv: &[u8], words: &[OcrTextBox]) -> (usize, f64) {
    let mut sum = 0.;
    let mut weight = 0;
    for row in std::str::from_utf8(tsv).unwrap_or_default().lines().skip(1) {
        let mut f = row.split('\t');
        if f.next() != Some("5") {
            continue;
        }
        let conf = f
            .nth(9)
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or_default();
        let len = f.next().unwrap_or_default().trim().chars().count();
        weight += len;
        sum += conf * len as f64;
    }
    debug_assert_eq!(
        weight,
        words.iter().map(|w| w.text.chars().count()).sum::<usize>()
    );
    (weight, sum / weight.max(1) as f64)
}
fn retry(words: &[OcrTextBox], qual: (usize, f64), mixed: bool) -> bool {
    let floor = if mixed { 94. } else { 88. };
    qual.1 < floor || words.iter().filter(|w| w.height <= 18.).count() * 2 >= words.len()
}
fn better(old: (usize, f64), new: (usize, f64)) -> bool {
    new.0 > 0
        && new.1 >= 88.
        && (old.0 == 0
            || (new.0 * 10 >= old.0 * 9 && new.0 * 2 <= old.0 * 3 && new.1 >= old.1 + 2.))
}

pub(super) fn read(image: &[u8], for_target: bool) -> Result<Vec<OcrTextBox>, String> {
    read_in(image, for_target, None, for_target)
}
pub(super) fn read_in(
    image: &[u8],
    for_target: bool,
    lang: Option<&str>,
    block: bool,
) -> Result<Vec<OcrTextBox>, String> {
    let _slot = SLOT.try_lock().map_err(|_| "Portable OCR busy")?;
    let size = dimensions(image).ok_or("Unsupported or oversized portable OCR image")?;
    let start = Instant::now();
    let runtime = verify(lang, start)?;
    let bytes = run(&runtime, image, block, start)?;
    let words = observed_boxes(&bytes, size, for_target)?;
    if for_target {
        return Ok(words);
    }
    let initial = quality(&bytes, &words);
    if retry(&words, initial, runtime.language.contains('+'))
        && start.elapsed() < Duration::from_secs(10)
    {
        if let Some(scaled) = enlarge(image, size) {
            if let Ok(next) = run(&runtime, &scaled, block || words.is_empty(), start) {
                if let Ok(mut alt) = parse(&next, (2 * size.0, 2 * size.1), false) {
                    if better(initial, quality(&next, &alt)) {
                        for w in &mut alt {
                            w.x /= 2.;
                            w.y /= 2.;
                            w.width /= 2.;
                            w.height /= 2.;
                        }
                        return Ok(alt);
                    }
                }
            }
        }
    }
    Ok(words)
}
// Do not turn a partially recognized control (e.g. "Save As") into a
// different action by trimming an uncertain prefix or suffix. When a row
// loses any word, withhold that whole line from targeting. Preserve raw
// recognition for non-action document reads. Compare counts per original
// line, not newly assigned segment indices.
fn observed_boxes(bytes: &[u8], size: (u32, u32), target: bool) -> Checked<Vec<OcrTextBox>> {
    let all = parse(bytes, size, false)?;
    if !target {
        return Ok(all);
    }
    let strict = parse(bytes, size, true)?;
    if strict.len() == all.len() {
        return Ok(all);
    }
    let mut retained = std::collections::BTreeMap::new();
    let key = |w: &OcrTextBox| {
        (
            w.x.to_bits(),
            w.y.to_bits(),
            w.width.to_bits(),
            w.height.to_bits(),
            w.text.clone(),
        )
    };
    for w in strict {
        *retained.entry(key(&w)).or_insert(0usize) += 1;
    }
    let mut original = std::collections::BTreeMap::new();
    for w in &all {
        *original.entry(key(w)).or_insert(0usize) += 1;
    }
    let mut veto = std::collections::BTreeSet::new();
    for w in &all {
        let k = key(w);
        if retained.get(&k) != original.get(&k) {
            veto.insert(w.line_index);
        }
    }
    Ok(all
        .into_iter()
        .filter(|w| !veto.contains(&w.line_index))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_retry_is_bounded_and_requires_confident_coverage() {
        assert!(!better((10, 60.), (10, 87.99)));
        assert!(!better((10, 70.), (8, 99.)));
        assert!(!better((10, 70.), (16, 99.)));
        assert!(!better((10, 95.), (10, 96.)));
        assert!(better((10, 85.), (9, 89.)));
        assert!(better((0, 0.), (4, 90.)));
        let sample = |alpha| {
            let mut png = Vec::new();
            let mut enc = png::Encoder::new(&mut png, 1, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.write_header()
                .unwrap()
                .write_image_data(&[0, 0, 0, alpha])
                .unwrap();
            png
        };
        let dark = sample(255);
        assert!(enlarge(&sample(254), (1, 1)).is_none());
        assert!(enlarge(&dark, (4096, 4096)).is_none());
        assert!(enlarge(&dark, (2, 1)).is_none());
        let big = enlarge(&dark, (1, 1)).unwrap();
        assert_eq!(dimensions(&big), Some((2, 2)));
        let mut rgb = [0u8; 4];
        png::Decoder::new(big.as_slice())
            .read_info()
            .unwrap()
            .next_frame(&mut rgb)
            .unwrap();
        assert_eq!(rgb, [255; 4]);
    }
    fn sample(rows: &str) -> Vec<u8> {
        format!("{HEADER}\r\n1\t1\t0\t0\t0\t0\t0\t0\t100\t60\t-1\t\r\n{rows}").into_bytes()
    }
    #[test]
    fn target_gaps_and_indic_text() {
        let data = sample("5\t1\t1\t1\t1\t1\t0\t2\t14\t9\t80\tघर\n5\t1\t1\t1\t1\t2\t16\t2\t9\t9\t79.99\tand\n5\t1\t1\t1\t1\t3\t27\t2\t18\t9\t99\tExit\n");
        let all = parse(&data, (100, 60), false).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].line_index, all[2].line_index);
        let safe = parse(&data, (100, 60), true).unwrap();
        assert_eq!(safe.len(), 2);
        assert_eq!(safe[0].text, "घर");
        assert_ne!(safe[0].line_index, safe[1].line_index);
        assert!(observed_boxes(&data, (100, 60), true).unwrap().is_empty());
    }
    #[test]
    fn malformed_is_not_blank() {
        assert!(parse(&sample(""), (100, 60), true).unwrap().is_empty());
        assert!(parse(&sample(""), (99, 60), true).is_err());
        assert!(parse(&[0xff], (100, 60), false).is_err());
        for tail in [
            "0\t0\t1\t1\tNaN\tX",
            "0\t0\t1\t1\t101\tX",
            "4294967295\t0\t1\t1\t88\tX",
            "0\t59\t1\t2\t88\tX",
            "1\t1\t1\t1\t88\tX\0",
        ] {
            assert!(parse(
                &sample(&format!("5\t1\t1\t1\t1\t1\t{tail}")),
                (100, 60),
                false
            )
            .is_err());
        }
    }
    #[test]
    fn strict_bundle_names() {
        assert!(valid_language("asm+eng") && valid_language("eng+hin"));
        assert!(
            !valid_language("eng+eng") && !valid_language("../hin") && !valid_language("hin+asm")
        );
        let h = "a".repeat(64);
        let base = format!("{h}  tesseract.exe\n{h}  eng.traineddata\n{h}  lib-1.dll\n");
        assert!(assets(&base).is_ok());
        for name in [
            "../lib.dll",
            "a:b.dll",
            "lib-1.DLL",
            "other.exe",
            "xxx.traineddata",
        ] {
            assert!(assets(&format!("{base}{h}  {name}")).is_err());
        }
    }
}
