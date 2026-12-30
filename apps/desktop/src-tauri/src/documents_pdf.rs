//! Bounded text-layer PDF extraction. No renderer, OCR, password handling or persistence.
//! lopdf 0.33 supports named encodings, Tj and TJ; it does not implement Identity-H
//! or ToUnicode CMaps. Fail explicitly rather than returning its placeholder text.
use lopdf::{
    content::{Content, Operation},
    Document, Object, ObjectId, Stream,
};
use std::collections::HashMap;
use std::{io::Read, path::Path};

pub(crate) const MAX_INPUT_BYTES: usize = 20 * 1024 * 1024;
const MAX_PAGES: usize = 100;
const MAX_PAGE_CONTENT_BYTES: usize = 2 * 1024 * 1024;
const MAX_CONTENT_BYTES: usize = 16 * 1024 * 1024;
// Verification is never run on an excerpt. Bound expanded text independently
// of compressed input, page streams and the later chat presentation budget.
const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PdfView {
    Annotated,
    Evidence,
}

fn append_page(output: &mut String, number: u32, text: &str, view: PdfView) -> Result<(), String> {
    let label = match view {
        PdfView::Annotated => format!("[Page {number}]\n"),
        PdfView::Evidence => String::new(),
    };
    let page = text.trim();
    if output.len() + label.len() + page.len() + 2 > MAX_TEXT_BYTES {
        return Err(format!(
            "PDF page {number}: text exceeds {MAX_TEXT_BYTES} bytes; no partial readback"
        ));
    }
    output.push_str(&label);
    output.push_str(page);
    output.push_str("\n\n");
    Ok(())
}
/// ToUnicode CMap decode bound; a larger mapping is refused, never
/// half-parsed.
const MAX_CMAP_BYTES: usize = 2 * 1024 * 1024;
/// A single bfrange entry wider than this is refuse-to-parse noise from a
/// malformed writer; a real text map never needs 65k+ contiguous codes.
const MAX_CID_RANGE: u32 = 65_535;

// The marker extract_pdf_text raises when the PDF parses cleanly but yields
// no text on ANY page — the scanned/image-only case the OCR fallback keys on.
// Callers must match on this phrase, never on arbitrary parse errors.
pub(crate) const NO_TEXT_LAYER_MARKER: &str = "No readable text layer";

// Per-image ceiling for the scanned-page lane; one stored JPEG page image
// above this size is skipped and disclosed, never passed half-parsed.
pub(crate) const MAX_OCR_IMAGE_BYTES: usize = 20 * 1024 * 1024;

pub(crate) fn extract_pdf_text(path: &Path) -> Result<String, String> {
    read_pdf(path, PdfView::Annotated)
}

/// No synthetic labels, no OCR, no notices in the evidence stream.
pub(crate) fn extract_pdf_body(path: &Path) -> Result<String, String> {
    read_pdf(path, PdfView::Evidence)
}

fn read_pdf(path: &Path, view: PdfView) -> Result<String, String> {
    // Take bounds the read even if the file grows after it is opened.
    let file = std::fs::File::open(path).map_err(|e| format!("Failed to open PDF: {e}"))?;
    let mut bytes = Vec::new();
    file.take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read PDF: {e}"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err("PDF exceeds the 20 MiB input limit; no text was returned.".into());
    }
    decode_pdf(&bytes, view)
}

pub(crate) fn attached_pdf_text(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err("PDF exceeds the 20 MiB input limit; no text was returned.".into());
    }
    decode_pdf(bytes, PdfView::Annotated)
}

pub(super) fn verified_pdf_bytes(bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err("PDF exceeds input budget".into());
    }
    decode_pdf(bytes, PdfView::Evidence)
}

fn decode_pdf(bytes: &[u8], view: PdfView) -> Result<String, String> {
    let pdf = Document::load_mem(bytes).map_err(|e| format!("Failed to parse PDF: {e}"))?;
    extract_document(pdf, view)
}

fn extract_document(mut pdf: Document, view: PdfView) -> Result<String, String> {
    if pdf.is_encrypted() {
        return Err(
            "Encrypted PDFs are not supported. No password or OCR fallback is attempted.".into(),
        );
    }
    validate_page_tree(&pdf)?;
    let pages = pdf.get_pages();
    if pages.is_empty() {
        return Err("PDF has no readable page tree.".into());
    }
    if pages.len() > MAX_PAGES {
        return Err(format!(
            "PDF exceeds the {MAX_PAGES}-page limit; no text was returned."
        ));
    }
    let mut output = String::new();
    let mut empty_pages = Vec::new();
    let mut content_bytes = 0;
    for (number, id) in &pages {
        let result = (|| -> Result<String, String> {
            check_parent_chain(&pdf, *id)?;
            let page = pdf.get_dictionary(*id).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            if let Ok(contents) = page.get(b"Contents") {
                read_contents(&pdf, contents, 0, &mut bytes)?;
            }
            content_bytes += bytes.len();
            if content_bytes > MAX_CONTENT_BYTES {
                return Err("decoded content exceeds 16 MiB".into());
            }
            // nom_parser in lopdf 0.33 accepts a parsed prefix. A final sentinel
            // must survive decoding, otherwise trailing malformed content was skipped.
            bytes.extend_from_slice(b"\nUnoOneContentEnd\n");
            let mut content =
                Content::decode(&bytes).map_err(|e| format!("invalid content stream: {e}"))?;
            if content.operations.pop().map(|op| op.operator) != Some("UnoOneContentEnd".into()) {
                return Err(
                    "malformed or unsupported content stream (partial extraction refused)".into(),
                );
            }
            let tounicode_fonts = normalize_text_operations(&pdf, *id, &mut content)?;
            if !tounicode_fonts.is_empty() {
                // Identity-H (and any other CID-keyed) font with a ToUnicode
                // CMap: extract through the CMap here. lopdf's extract_text
                // cannot decode these; refusing them turned every modern
                // PDF (Word/Chrome exports) away.
                let text = extract_tounicode_text(&pdf, *id, &content, &tounicode_fonts, view)?;
                return Ok(text);
            }
            let normalized = content.encode().map_err(|e| e.to_string())?;
            // Avoid get_page_content's silent skip/fallback behavior: use only
            // the streams we resolved and decoded successfully above.
            let stream = pdf.add_object(Stream::new(lopdf::Dictionary::new(), normalized));
            pdf.get_object_mut(*id)
                .and_then(Object::as_dict_mut)
                .map_err(|e| e.to_string())?
                .set("Contents", stream);
            pdf.extract_text(&[*number])
                .map_err(|e| format!("text extraction failed: {e}"))
        })();
        let text =
            result.map_err(|e| format!("PDF page {number}: {e}. No partial text was returned."))?;
        if text.trim().is_empty() {
            empty_pages.push(number.to_string());
            continue;
        }
        append_page(&mut output, *number, &text, view)?;
    }
    if output.is_empty() {
        return Err(format!(
            "{NO_TEXT_LAYER_MARKER}. This PDF parsed cleanly but its pages have no extractable \
             text (scanned, image-only or unsupported encoding); OCR is the caller's decision."
        ));
    }
    if view == PdfView::Evidence {
        if !empty_pages.is_empty() {
            return Err(format!(
                "Cannot verify PDF: no text on pages {}",
                empty_pages.join(", ")
            ));
        }
        return Ok(output);
    }
    if !empty_pages.is_empty() {
        output.push_str(&format!(
            "\n\n[No readable text layer on pages {}. These pages were not OCR-processed.]",
            empty_pages.join(", ")
        ));
    }
    output.push_str("\n\n[PDF text layer only; images are not OCR-processed. Reading order and layout may differ from the original.]");
    Ok(output)
}

// Scanned-page lane (2026-11-11 owner ask: "we should have ocr reader").
// A scanned PDF stores each page as an Image XObject, typically JPEG
// (DCTDecode). lopdf keeps those stored bytes VERBATIM in `stream.content`,
// so the page image can be handed to the local OCR engine without any
// decoder here. Honesty rules:
// - only DCTDecode (JPEG) images are collected; CCITT/JBIG and filter-less
//   images are skipped and DISCLOSED, never guessed at;
// - every image is bounded by MAX_OCR_IMAGE_BYTES and at most `max_images`
//   are collected; oversized page images are skipped and disclosed.
#[derive(Debug)]
pub(crate) struct PdfPageImages {
    pub(crate) images: Vec<(u32, Vec<u8>)>,
    pub(crate) skipped: Vec<String>,
}

pub(crate) fn extract_pdf_page_images(
    path: &Path,
    max_images: usize,
) -> Result<PdfPageImages, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("Failed to open PDF: {e}"))?;
    let mut bytes = Vec::new();
    file.take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Failed to read PDF: {e}"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err("PDF exceeds the 20 MiB input limit; no page images were returned.".into());
    }
    let pdf = Document::load_mem(&bytes).map_err(|e| format!("Failed to parse PDF: {e}"))?;
    if pdf.is_encrypted() {
        return Err("Encrypted PDFs are not supported; no page image was taken.".into());
    }
    validate_page_tree(&pdf)?;
    let pages = pdf.get_pages();
    let mut out = PdfPageImages {
        images: Vec::new(),
        skipped: Vec::new(),
    };
    for (number, id) in &pages {
        if out.images.len() >= max_images {
            break;
        }
        let resources = pdf.get_page_resources(*id).0;
        let xobjects = resources
            .as_ref()
            .and_then(|r| r.get(b"XObject").ok())
            .and_then(|o| pdf.dereference(o).map(|(_, o)| o).ok())
            .and_then(|o| o.as_dict().ok());
        let xobjects = match xobjects {
            Some(x) => x,
            // A page with no XObject resources simply has no placed image.
            None => continue,
        };
        for (name, xr) in xobjects {
            let name = String::from_utf8_lossy(name);
            if out.images.len() >= max_images {
                break;
            }
            let Ok((_, obj)) = pdf.dereference(xr) else {
                continue;
            };
            let Object::Stream(stream) = obj else {
                continue;
            };
            if stream
                .dict
                .get(b"Subtype")
                .and_then(Object::as_name_str)
                .ok()
                != Some("Image")
            {
                continue;
            }
            let jpeg = stream
                .filters()
                .map(|filters| filters.as_slice() == ["DCTDecode"])
                .unwrap_or(false);
            if !jpeg {
                out.skipped
                    .push(format!("page {number} image '{name}' is not JPEG (DCTDecode); it was not re-encoded or guessed at"));
                continue;
            }
            if stream.content.len() > MAX_OCR_IMAGE_BYTES {
                out.skipped.push(format!(
                    "page {number} image '{name}' exceeds the {} MiB page-image limit",
                    MAX_OCR_IMAGE_BYTES / (1024 * 1024)
                ));
                continue;
            }
            if stream.content.is_empty() {
                continue;
            }
            out.images.push((*number, stream.content.clone()));
        }
    }
    Ok(out)
}

// get_pages is permissive about broken Kids references; verify the tree first.
fn validate_page_tree(pdf: &Document) -> Result<(), String> {
    fn visit(
        pdf: &Document,
        id: ObjectId,
        depth: usize,
        seen: &mut std::collections::HashSet<ObjectId>,
        pages: &mut usize,
    ) -> Result<usize, String> {
        if depth > 64 || !seen.insert(id) {
            return Err("PDF page tree is cyclic or too deep.".into());
        }
        let node = pdf
            .get_dictionary(id)
            .map_err(|e| format!("Invalid PDF page tree: {e}"))?;
        let kind = node
            .get(b"Type")
            .and_then(Object::as_name_str)
            .map_err(|e| e.to_string())?;
        if kind == "Page" {
            *pages += 1;
            if *pages > MAX_PAGES {
                return Err(format!(
                    "PDF exceeds the {MAX_PAGES}-page limit; no text was returned."
                ));
            }
            return Ok(1);
        }
        if kind != "Pages" {
            return Err("Invalid PDF page tree node type.".into());
        }
        let kids = node
            .get(b"Kids")
            .and_then(Object::as_array)
            .map_err(|e| e.to_string())?;
        let mut count = 0;
        for kid in kids {
            count += visit(
                pdf,
                kid.as_reference().map_err(|e| e.to_string())?,
                depth + 1,
                seen,
                pages,
            )?;
        }
        if node
            .get(b"Count")
            .and_then(Object::as_i64)
            .map_err(|e| e.to_string())?
            != count as i64
        {
            return Err("PDF page tree count mismatch; no partial text was returned.".into());
        }
        Ok(count)
    }
    let root = pdf
        .catalog()
        .and_then(|c| c.get(b"Pages"))
        .and_then(Object::as_reference)
        .map_err(|e| format!("Invalid PDF page tree: {e}"))?;
    visit(pdf, root, 0, &mut std::collections::HashSet::new(), &mut 0)?;
    Ok(())
}

fn check_parent_chain(pdf: &Document, id: ObjectId) -> Result<(), String> {
    let mut next = Some(id);
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = next {
        if !seen.insert(id) || seen.len() > 64 {
            return Err("cyclic or excessively deep page parent chain".into());
        }
        let page = pdf.get_dictionary(id).map_err(|e| e.to_string())?;
        next = match page.get(b"Parent") {
            Ok(parent) => Some(parent.as_reference().map_err(|e| e.to_string())?),
            Err(_) => None,
        };
    }
    Ok(())
}

fn read_contents(
    pdf: &Document,
    object: &Object,
    depth: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    if depth > 32 {
        return Err("cyclic or excessively deep content references".into());
    }
    match object {
        Object::Reference(id) => read_contents(
            pdf,
            pdf.get_object(*id).map_err(|e| e.to_string())?,
            depth + 1,
            out,
        )?,
        Object::Array(items) => {
            for item in items {
                read_contents(pdf, item, depth + 1, out)?;
            }
        }
        Object::Stream(stream) => {
            // lopdf has no bounded decompressor API. This checks the decoded
            // size before parsing, not peak allocation inside the dependency.
            let decoded = if stream.dict.has(b"Filter") {
                // lopdf 0.33 swallows some Flate/LZW decode errors. Support a
                // single ordinary Flate stream and verify its zlib checksum;
                // reject other filter chains rather than accepting partial bytes.
                if stream.filters().map_err(|e| e.to_string())? != ["FlateDecode"]
                    || stream.dict.has(b"DecodeParms")
                {
                    return Err(
                        "cannot decode content filter: only plain FlateDecode is supported".into(),
                    );
                }
                let decoded = stream
                    .decompressed_content()
                    .map_err(|e| format!("cannot decode content filter: {e}"))?;
                verify_zlib(&stream.content, &decoded)?;
                decoded
            } else {
                stream.content.clone()
            };
            if out.len().saturating_add(decoded.len()).saturating_add(1) > MAX_PAGE_CONTENT_BYTES {
                return Err("page content exceeds 2 MiB decoded limit".into());
            }
            out.extend(decoded);
            out.push(b'\n');
        }
        Object::Null => {}
        _ => return Err("page content is not a stream or stream array".into()),
    }
    Ok(())
}

fn verify_zlib(encoded: &[u8], decoded: &[u8]) -> Result<(), String> {
    if encoded.len() < 6
        || encoded[0] & 15 != 8
        || encoded[1] & 32 != 0
        || (u16::from(encoded[0]) * 256 + u16::from(encoded[1])) % 31 != 0
    {
        return Err("invalid Flate/zlib header".into());
    }
    let (mut a, mut b) = (1u32, 0u32);
    for byte in decoded {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    let expected = u32::from_be_bytes(
        encoded[encoded.len() - 4..]
            .try_into()
            .map_err(|_| "missing Flate checksum")?,
    );
    if expected != (b << 16 | a) {
        return Err("Flate checksum mismatch (partial decompression refused)".into());
    }
    Ok(())
}

/// Normalizes the decoded content into the shape extract_text expects and
/// returns the resource names of fonts carrying a ToUnicode CMap. Text on
/// such fonts is NOT shape-checked against the named-encoding whitelist
/// (their 2-byte CID strings are decoded by `extract_tounicode_text`, not by
/// extract_text); text on any other font keeps the old whitelist contract.
fn normalize_text_operations(
    pdf: &Document,
    id: ObjectId,
    content: &mut Content<Vec<Operation>>,
) -> Result<std::collections::HashSet<Vec<u8>>, String> {
    let fonts = pdf.get_page_fonts(id);
    let mut selected_font = None;
    let mut tounicode_fonts = std::collections::HashSet::new();
    let mut normalized = Vec::new();
    for mut op in std::mem::take(&mut content.operations) {
        match op.operator.as_str() {
            "T*" => normalized.push(Operation::new("ET", vec![])),
            "Td" | "TD" => {
                if op.operands.len() != 2 {
                    return Err("invalid text-position operands".into());
                }
                if op.operands[1].as_float().map_err(|e| e.to_string())? != 0.0 {
                    // extract_text ignores vertical positioning. Supply a line
                    // separator without claiming exact original layout.
                    normalized.push(Operation::new("ET", vec![]));
                }
            }
            "Tf" => {
                if op.operands.len() != 2 {
                    return Err("invalid Tf operands".into());
                }
                let name = op.operands[0].as_name().map_err(|e| e.to_string())?;
                let font = fonts.get(name).ok_or("text font resource is missing")?;
                selected_font = Some(name.to_vec());
                if font.has(b"ToUnicode") {
                    tounicode_fonts.insert(name.to_vec());
                }
            }
            "Tj" | "TJ" | "'" | "\"" => {
                let font_bytes = selected_font.as_ref().ok_or("text has no selected font")?;
                let font = fonts.get(font_bytes).ok_or("text has no selected font")?;
                let tounicode = font.has(b"ToUnicode");
                if !tounicode {
                    let encoding = font.get_font_encoding();
                    if font.get(b"Encoding").is_ok_and(|e| e.as_name().is_err())
                        || !matches!(
                            encoding,
                            "StandardEncoding"
                                | "MacRomanEncoding"
                                | "MacExpertEncoding"
                                | "WinAnsiEncoding"
                                | "UniGB-UCS2-H"
                                | "UniGB−UTF16−H"
                        )
                    {
                        return Err(format!("unsupported font encoding/CMap ({encoding}); this extractor does not implement ToUnicode or Identity-H"));
                    }
                }
                let count = if op.operator == "\"" { 3 } else { 1 };
                if op.operands.len() != count {
                    return Err("invalid text operator operands".into());
                }
                let text = op.operands.last().ok_or("missing text operand")?;
                if op.operator == "TJ" {
                    let items = text.as_array().map_err(|e| e.to_string())?;
                    if !items.iter().all(|item| {
                        matches!(
                            item,
                            Object::String(_, _) | Object::Integer(_) | Object::Real(_)
                        )
                    }) {
                        return Err("invalid TJ array".into());
                    }
                } else {
                    text.as_str().map_err(|e| e.to_string())?;
                }
                if op.operator == "'" || op.operator == "\"" {
                    normalized.push(Operation::new("ET", vec![]));
                    op = Operation::new("Tj", vec![text.clone()]);
                }
            }
            "Do" => {
                // Form XObjects can contain text that extract_text does not visit.
                // Reject them rather than silently omitting it. Images are disclosed.
                let name = op
                    .operands
                    .first()
                    .ok_or("missing XObject name")?
                    .as_name()
                    .map_err(|e| e.to_string())?;
                let (local, parents) = pdf.get_page_resources(id);
                let resources = local
                    .into_iter()
                    .chain(parents.iter().filter_map(|id| pdf.get_dictionary(*id).ok()));
                let mut image = false;
                for resource in resources {
                    if let Ok(xobjects) = resource
                        .get(b"XObject")
                        .and_then(|o| pdf.dereference(o).map(|(_, o)| o))
                        .and_then(Object::as_dict)
                    {
                        if let Ok(object) = xobjects
                            .get(name)
                            .and_then(|o| pdf.dereference(o).map(|(_, o)| o))
                            .and_then(Object::as_stream)
                        {
                            image = object
                                .dict
                                .get(b"Subtype")
                                .and_then(Object::as_name_str)
                                .ok()
                                == Some("Image");
                            break;
                        }
                    }
                }
                if !image {
                    return Err(
                        "Form or unresolved XObject is not supported for text extraction".into(),
                    );
                }
            }
            _ => {}
        }
        normalized.push(op);
    }
    content.operations = normalized;
    Ok(tounicode_fonts)
}

// ---------------------------------------------------------------------------
// ToUnicode (CID-keyed) text lane — the Identity-H cure.
//
// Most PDFs written by modern tools carry Type0 fonts with an Identity-H
// encoding plus a ToUnicode CMap mapping each 2-byte CID to its Unicode
// text. This lane walks the SAME normalized operations extract_text walks,
// tracks the current font, and decodes each string operand through that
// font's CMap. Honesty rules: an unmapped CID is skipped and COUNTED (never
// substituted with a guess), and any decode problem is an ordinary error.
// ---------------------------------------------------------------------------

/// A parsed ToUnicode CMap: raw CID bytes → unicode text.
#[derive(Debug, Default)]
struct CidMap {
    /// Source-code length in bytes, from begincodespacerange (Identity-H: 2).
    code_len: usize,
    entries: HashMap<Vec<u8>, String>,
}

/// UTF-16BE bytes → String. NULS are skipped; unpaired surrogates become
/// U+FFFD, the replacement every mainstream reader applies.
fn utf16be_to_string(bytes: &[u8]) -> String {
    bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
        .filter(|unit| *unit != 0)
        .map(|unit| char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}'))
        .collect()
}

fn be_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() || bytes.len() > 4 {
        return None;
    }
    let mut value = 0u32;
    for byte in bytes {
        value = value * 256 + u32::from(*byte);
    }
    Some(value)
}

enum Tok {
    Word(Vec<u8>),
    Hex(Vec<u8>),
    Arr(Vec<Vec<u8>>),
}

/// Minimal ToUnicode-CMap scanner. Everything that is not `<hex>`, a bare
/// word, or `[...]` is separator noise from the CMap grammar.
struct CmapTokens<'a> {
    bytes: &'a [u8],
    pos: usize,
    lookahead: Option<Option<Tok>>,
}

impl<'a> CmapTokens<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        CmapTokens {
            bytes,
            pos: 0,
            lookahead: None,
        }
    }
    fn scan(&mut self) -> Option<Tok> {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'<' => {
                    self.pos += 1;
                    let close = self.bytes[self.pos..]
                        .iter()
                        .position(|c| *c == b'>')
                        .map(|c| self.pos + c)?;
                    let hex = hex_digits(&self.bytes[self.pos..close]);
                    self.pos = close + 1;
                    return Some(Tok::Hex(hex));
                }
                b'[' => {
                    self.pos += 1;
                    let mut children = Vec::new();
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b']' {
                        if self.bytes[self.pos] == b'<' {
                            let close = self.bytes[self.pos + 1..]
                                .iter()
                                .position(|c| *c == b'>')
                                .map(|c| self.pos + 1 + c)
                                .unwrap_or(self.bytes.len());
                            children.push(hex_digits(&self.bytes[self.pos + 1..close]));
                            self.pos = close;
                        } else {
                            self.pos += 1;
                        }
                    }
                    self.pos += 1; // ']'
                    return Some(Tok::Arr(children));
                }
                c if c.is_ascii_alphanumeric() => {
                    let start = self.pos;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos].is_ascii_alphanumeric()
                    {
                        self.pos += 1;
                    }
                    return Some(Tok::Word(self.bytes[start..self.pos].to_vec()));
                }
                _ => self.pos += 1,
            }
        }
        None
    }
    fn next(&mut self) -> Option<Tok> {
        if let Some(token) = self.lookahead.take() {
            return token;
        }
        self.scan()
    }
    fn peek_word(&mut self) -> Option<&[u8]> {
        if self.lookahead.is_none() {
            let token = self.scan();
            self.lookahead = Some(token);
        }
        match self.lookahead.as_ref() {
            Some(Some(Tok::Word(word))) => Some(word.as_slice()),
            _ => None,
        }
    }
}

/// Hex digits to bytes; an odd trailing nibble is padded, per the PDF spec.
fn hex_digits(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() / 2 + 1);
    let mut digits = bytes
        .iter()
        .filter(|c| c.is_ascii_hexdigit())
        .map(|c| match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => c - b'A' + 10,
        });
    while let Some(hi) = digits.next() {
        let lo = digits.next().unwrap_or(0);
        out.push(hi * 16 + lo);
    }
    out
}

fn parse_cmap(bytes: &[u8]) -> CidMap {
    let mut cmap = CidMap {
        code_len: 2,
        entries: HashMap::new(),
    };
    let mut tokens = CmapTokens::new(bytes);
    while let Some(token) = tokens.next() {
        let word = match &token {
            Tok::Word(word) => word.clone(),
            _ => continue,
        };
        match word.as_slice() {
            b"begincodespacerange" => {
                if let Some(Tok::Hex(start)) = tokens.next() {
                    let len = start.len();
                    if (1..=4).contains(&len) {
                        cmap.code_len = len;
                    }
                }
            }
            b"beginbfchar" => {
                while tokens.peek_word() != Some(b"endbfchar") {
                    let Some(Tok::Hex(src)) = tokens.next() else {
                        break;
                    };
                    match tokens.next() {
                        Some(Tok::Hex(dst)) => {
                            let text = utf16be_to_string(&dst);
                            if !text.is_empty() {
                                cmap.entries.insert(src, text);
                            }
                        }
                        Some(Tok::Arr(children)) => {
                            if let Some(first) = children.first() {
                                let text = utf16be_to_string(first);
                                if !text.is_empty() {
                                    cmap.entries.insert(src, text);
                                }
                            }
                        }
                        _ => break,
                    }
                }
                tokens.next(); // endbfchar
            }
            b"beginbfrange" => {
                while tokens.peek_word() != Some(b"endbfchar")
                    && tokens.peek_word() != Some(b"endbfrange")
                {
                    let (Some(Tok::Hex(start)), Some(Tok::Hex(end)), dst) =
                        (tokens.next(), tokens.next(), tokens.next())
                    else {
                        break;
                    };
                    match dst {
                        Some(Tok::Hex(value)) => insert_bfrange(&mut cmap, &start, &end, &value),
                        Some(Tok::Arr(children)) if !children.is_empty() => {
                            // dstArray form: cid → children[delta mod n].
                            insert_bfrange(&mut cmap, &start, &end, children.first().unwrap());
                        }
                        _ => {}
                    }
                }
                tokens.next(); // terminator
            }
            _ => {}
        }
    }
    cmap
}

fn insert_bfrange(cmap: &mut CidMap, start: &[u8], end: &[u8], dst: &[u8]) {
    if start.is_empty()
        || start.len() != end.len()
        || start.len() > 4
        || !dst.len().is_multiple_of(2)
    {
        return;
    }
    let (Some(start_code), Some(end_code)) = (be_u32(start), be_u32(end)) else {
        return;
    };
    if end_code < start_code || end_code - start_code > MAX_CID_RANGE {
        // Absurd or malformed range: skip it rather than build a huge map.
        return;
    }
    let len = start.len();
    for delta in 0..=(end_code - start_code) {
        let mut value: Vec<u8> = Vec::with_capacity(dst.len());
        if dst.len() == 2 {
            let base = u16::from_be_bytes([dst[0], dst[1]]);
            let Some(code) = base.checked_add(delta as u16) else {
                break;
            };
            value.extend_from_slice(&code.to_be_bytes());
        } else {
            let mut last = u16::from_be_bytes([dst[dst.len() - 2], dst[dst.len() - 1]]);
            let Some(added) = last.checked_add(delta as u16) else {
                break;
            };
            last = added;
            value.extend_from_slice(&dst[..dst.len() - 2]);
            value.extend_from_slice(&last.to_be_bytes());
        }
        let text = utf16be_to_string(&value);
        if !text.is_empty() {
            cmap.entries
                .insert((start_code + delta).to_be_bytes()[4 - len..].to_vec(), text);
        }
    }
}

/// Walks the normalized operations and decodes every string through the
/// page's ToUnicode CMaps (simple whitelisted fonts on a mixed page decode
/// through lopdf, exactly as extract_text would).
fn extract_tounicode_text(
    pdf: &Document,
    page_id: ObjectId,
    content: &Content<Vec<Operation>>,
    tounicode_fonts: &std::collections::HashSet<Vec<u8>>,
    view: PdfView,
) -> Result<String, String> {
    let fonts = pdf.get_page_fonts(page_id);
    let mut cmaps: HashMap<Vec<u8>, CidMap> = HashMap::new();
    let mut simple: HashMap<Vec<u8>, String> = HashMap::new();
    for (name, font) in &fonts {
        if tounicode_fonts.contains(name) {
            let map = parse_to_unicode(pdf, font)?;
            cmaps.insert(name.clone(), map);
        } else {
            simple.insert(name.clone(), font.get_font_encoding().to_string());
        }
    }
    let mut out = String::new();
    let mut missing: usize = 0;
    let mut current_font: Option<Vec<u8>> = None;
    for op in &content.operations {
        match op.operator.as_str() {
            "Tf" => {
                current_font = Some(
                    op.operands
                        .first()
                        .ok_or("missing Tf name")?
                        .as_name()
                        .map_err(|e| e.to_string())?
                        .to_vec(),
                );
            }
            "Tj" => {
                let bytes = op
                    .operands
                    .first()
                    .ok_or("missing text operand")?
                    .as_str()
                    .map_err(|e| e.to_string())?;
                let text = decode_string(bytes, &current_font, &cmaps, &simple, &mut missing)?;
                if text.len() > MAX_TEXT_BYTES.saturating_sub(out.len()) {
                    return Err("PDF page text exceeds readback limit".into());
                }
                out.push_str(&text);
            }
            "TJ" => {
                let items = op
                    .operands
                    .first()
                    .ok_or("missing text operand")?
                    .as_array()
                    .map_err(|e| e.to_string())?;
                for item in items {
                    if let Object::String(bytes, _) = item {
                        let text =
                            decode_string(bytes, &current_font, &cmaps, &simple, &mut missing)?;
                        if text.len() > MAX_TEXT_BYTES.saturating_sub(out.len()) {
                            return Err("PDF page text exceeds readback limit".into());
                        }
                        out.push_str(&text);
                    }
                }
            }
            "ET" => out.push('\n'),
            _ => {}
        }
    }
    let mut text = out;
    if missing > 0 {
        if view == PdfView::Evidence {
            return Err(format!("cannot verify {missing} unmapped character(s)"));
        }
        text.push_str(&format!(
            "\n[{missing} character(s) had no ToUnicode mapping and were skipped; \
             nothing was invented for them.]"
        ));
    }
    Ok(text)
}

fn parse_to_unicode(pdf: &Document, font: &lopdf::Dictionary) -> Result<CidMap, String> {
    let reference = font
        .get(b"ToUnicode")
        .map_err(|e| format!("ToUnicode font stream unreadable: {e}"))?;
    let (_, object) = pdf
        .dereference(reference)
        .map_err(|e| format!("ToUnicode stream unreadable: {e}"))?;
    let stream = object
        .as_stream()
        .map_err(|e| format!("ToUnicode stream is not a stream: {e}"))?;
    let decoded = if stream.dict.has(b"Filter") {
        // Same contract as content streams: one plain Flate layer or refuse.
        if stream.filters().map_err(|e| e.to_string())? != ["FlateDecode"]
            || stream.dict.has(b"DecodeParms")
        {
            return Err(
                "cannot decode ToUnicode stream: only plain FlateDecode is supported".into(),
            );
        }
        let decoded = stream
            .decompressed_content()
            .map_err(|e| format!("cannot decode ToUnicode stream: {e}"))?;
        verify_zlib(&stream.content, &decoded)?;
        decoded
    } else {
        stream.content.clone()
    };
    if decoded.len() > MAX_CMAP_BYTES {
        return Err(format!(
            "ToUnicode CMap exceeds the {} MiB limit",
            MAX_CMAP_BYTES / (1024 * 1024)
        ));
    }
    Ok(parse_cmap(&decoded))
}

fn decode_string(
    bytes: &[u8],
    current_font: &Option<Vec<u8>>,
    cmaps: &HashMap<Vec<u8>, CidMap>,
    simple: &HashMap<Vec<u8>, String>,
    missing: &mut usize,
) -> Result<String, String> {
    let name = current_font.as_ref().ok_or("text has no selected font")?;
    if let Some(cmap) = cmaps.get(name) {
        let mut text = String::new();
        if cmap.code_len == 0 || !bytes.len().is_multiple_of(cmap.code_len) {
            return Err(format!(
                "text is {} bytes, not a multiple of the CMap source-code length {}; extraction refused",
                bytes.len(),
                cmap.code_len
            ));
        }
        for chunk in bytes.chunks_exact(cmap.code_len) {
            match cmap.entries.get(chunk) {
                Some(decoded) => {
                    if decoded.len() > MAX_TEXT_BYTES.saturating_sub(text.len()) {
                        return Err("ToUnicode expansion exceeds the PDF text limit".into());
                    }
                    text.push_str(decoded);
                }
                None => *missing += 1,
            }
        }
        return Ok(text);
    }
    let Some(encoding) = simple.get(name) else {
        return Err("text has no selected font".into());
    };
    Ok(Document::decode_text(Some(encoding.as_str()), bytes))
}

#[cfg(test)]
#[path = "documents_pdf_tests.rs"]
mod tests;
