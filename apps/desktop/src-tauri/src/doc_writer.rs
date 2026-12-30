//! Document renderers for the `doc.create` tool (2026-10-02 universal-agent
//! cycle). Pure Rust, zero new dependencies: PDF via the already-vendored
//! `lopdf`, DOCX via the already-vendored `zip` crate, MD/TXT as plain text.
//!
//! **Round-trip contract.** The PDF renderer emits escaped WinAnsi literal
//! strings for lopdf text extraction; DOCX uses ZIP/XML. Tests round-trip
//! both formats through the desktop readers. Text-only PDF uses base-14
//! Helvetica fonts, without font embedding. Text outside WinAnsi is rejected
//! with guidance to use DOCX/TXT instead of writing a visually broken PDF.
//! Existing files are never rewritten by this renderer.

use lopdf::dictionary;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

/// A4 portrait, base-14 fonts, 11pt body with a 16pt title.
const PAGE_WIDTH: i64 = 595;
const PAGE_HEIGHT: i64 = 842;
const MARGIN: i64 = 56;
const TITLE_SIZE: i64 = 16;
const BODY_SIZE: i64 = 11;
const BODY_LEADING: i64 = 16;
/// Body lines per page; page 1 also carries the title at the top.
pub(crate) const LINES_PER_PAGE: usize = 45;

// Conservative upper bounds in thousandths of an em for Helvetica and
// Helvetica-Bold. A word must stay intact for semantic readback.
fn glyph_width(ch: char) -> i64 {
    match ch {
        ' ' => 278,
        'i' | 'l' | '.' | ',' | ':' | ';' | '!' => 334,
        'm' | 'w' | 'M' | 'W' => 1000,
        'a'..='z' | '0'..='9' => 612,
        'A'..='Z' => 800,
        _ => 1100,
    }
}

#[cfg(test)]
fn line_width(text: &str, size: i64) -> i64 {
    (text.chars().map(glyph_width).sum::<i64>() * size + 999) / 1000
}

fn layout_lines(lines: &[String]) -> Result<Vec<&str>, String> {
    let mut out = Vec::new();
    let max_width = (PAGE_WIDTH - 2 * MARGIN) * 1000 / BODY_SIZE;
    for line in lines {
        let mut start = 0;
        let mut width = 0;
        let mut split = None;
        for (i, ch) in line.char_indices() {
            if ch.is_whitespace() {
                split = Some(i + ch.len_utf8());
            }
            width += glyph_width(ch);
            if width > max_width {
                let end = split.take().ok_or(
                    "PDF word exceeds printable width. Use DOCX or TXT to preserve unbroken text.",
                )?;
                out.push(line[start..end].trim_end());
                start = end;
                width = line[start..i + ch.len_utf8()]
                    .chars()
                    .map(glyph_width)
                    .sum();
            }
        }
        if start < line.len() || line.is_empty() {
            out.push(&line[start..]);
        }
        if out.len() > 100 * LINES_PER_PAGE {
            return Err(
                "PDF would exceed the reader's 100-page limit. Split it or use DOCX.".into(),
            );
        }
    }
    Ok(out)
}

fn layout_title_lines(title: &str, size: i64) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let max_width = (PAGE_WIDTH - 2 * MARGIN) * 1000 / size;
    for line in title.lines() {
        let mut start = 0;
        let mut width = 0;
        let mut split = None;
        for (i, ch) in line.char_indices() {
            if ch.is_whitespace() {
                split = Some(i + ch.len_utf8());
            }
            width += glyph_width(ch);
            if width > max_width {
                let end = split.take().ok_or(
                    "PDF title word exceeds printable width. Shorten it or use DOCX.",
                )?;
                out.push(line[start..end].trim_end().to_owned());
                start = end;
                width = line[start..i + ch.len_utf8()]
                    .chars()
                    .map(glyph_width)
                    .sum();
            }
        }
        if start < line.len() || line.is_empty() {
            out.push(line[start..].to_owned());
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    Ok(out)
}
/// Renders `title` + `lines` into a valid PDF. See the module docs for the
/// content-stream shape and its round-trip guarantee.
pub(crate) fn render_pdf_bytes(title: &str, lines: &[String]) -> Result<Vec<u8>, String> {
    let mut doc = Document::with_version("1.4");

    // Base-14 Type1 fonts — no embedding, no new resources.
    let regular_font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica",
        "Encoding" => "WinAnsiEncoding",
    });
    let bold_font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "BaseFont" => "Helvetica-Bold",
        "Encoding" => "WinAnsiEncoding",
    });
    let resources_id = doc.add_object(dictionary! {
        "Font" => dictionary! {
            "F1" => regular_font_id,
            "F2" => bold_font_id,
        },
    });

    // Never paint off-page text which can pass extraction but be invisible.
    let title_lines = layout_title_lines(title, TITLE_SIZE)?;
    let wrapped = layout_lines(lines)?;
    let mut pages: Vec<Vec<&str>> = wrapped
        .chunks(LINES_PER_PAGE)
        .map(|chunk| chunk.to_vec())
        .collect();
    if pages.is_empty() {
        // A document with no body still has (at least) the title page.
        pages.push(Vec::new());
    }

    let pages_id = doc.new_object_id();
    let mut page_ids: Vec<ObjectId> = Vec::new();
    for (index, page_lines) in pages.iter().enumerate() {
        if (index > 0 || title.trim().is_empty())
            && page_lines.iter().all(|line| line.trim().is_empty())
        {
            return Err(format!(
                "Page {} would have no verifiable PDF text. Remove excess blank lines.",
                index + 1
            ));
        }
        let content = pdf_page_content(&title_lines, page_lines, index == 0)?;
        let content_id =
            doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), PAGE_WIDTH.into(), PAGE_HEIGHT.into()],
        });
        page_ids.push(page_id);
    }
    doc.set_object(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => page_ids.iter().map(|id| Object::Reference(*id)).collect::<Vec<_>>(),
            "Count" => page_ids.len() as i64,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let mut bytes = Vec::new();
    doc.save_to(&mut bytes)
        .map_err(|error| format!("cannot encode the PDF document: {error}"))?;
    Ok(bytes)
}

/// One page of text operators, with escaped and encoded literal operands.
fn pdf_page_content(title_lines: &[String], lines: &[&str], with_title: bool) -> Result<String, String> {
    let mut content = String::new();
    let title_leading = TITLE_SIZE + 6;
    if with_title {
        content.push_str("BT\n");
        content.push_str(&format!("/F2 {TITLE_SIZE} Tf\n"));
        for (index, title_line) in title_lines.iter().enumerate() {
            if index == 0 {
                content.push_str(&format!(
                    "{MARGIN} {} Td\n",
                    PAGE_HEIGHT - MARGIN - TITLE_SIZE
                ));
            } else {
                content.push_str(&format!("0 -{title_leading} Td\n"));
            }
            if !title_line.is_empty() {
                content.push_str(&pdf_text_line(title_line)?);
                content.push_str(" Tj\n");
            }
        }
        content.push_str("ET\n");
    }
    let title_extra = if with_title {
        title_lines.len().saturating_sub(1) as i64 * title_leading
    } else {
        0
    };
    let mut y = PAGE_HEIGHT - MARGIN - TITLE_SIZE - 24 - BODY_SIZE - title_extra;
    if !with_title {
        y = PAGE_HEIGHT - MARGIN - TITLE_SIZE;
    }
    content.push_str("BT\n");
    content.push_str(&format!("/F1 {BODY_SIZE} Tf\n"));
    content.push_str(&format!("{MARGIN} {y} Td\n"));
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            // Move down one line; an empty line advances without painting.
            content.push_str(&format!("0 -{BODY_LEADING} Td\n"));
        }
        if !line.is_empty() {
            content.push_str(&pdf_text_line(line)?);
            content.push_str(" Tj\n");
        }
    }
    content.push_str("ET\n");
    Ok(content)
}

/// Encode PDF literals, never interpolate caller text as content operators.
fn pdf_text_line(text: &str) -> Result<String, String> {
    let folded = text.replace(['\r', '\n', '\t'], " ");
    if folded.chars().any(char::is_control) {
        return Err("PDF text contains a non-printing control. Use DOCX or TXT.".into());
    }
    let bytes = Document::encode_text(Some("WinAnsiEncoding"), &folded);
    if Document::decode_text(Some("WinAnsiEncoding"), &bytes) != folded {
        return Err("PDF export supports WinAnsi text only with its built-in fonts. Use DOCX or TXT to preserve this Unicode text.".into());
    }
    let mut literal = String::from("(");
    for byte in bytes {
        match byte {
            b'(' | b')' | b'\\' => {
                literal.push('\\');
                literal.push(char::from(byte));
            }
            32..=126 => literal.push(char::from(byte)),
            _ => literal.push_str(&format!("\\{byte:03o}")),
        }
    }
    literal.push(')');
    Ok(literal)
}

// Test-only fixtures (called from granted_fs's cfg(test) module, and stubbed
// honestly in the adapter template which has no lopdf/png). cfg(test) keeps
// them out of every release binary.
#[cfg(test)]
pub(crate) fn render_scanned_pdf_bytes(raw_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut pdf = Document::with_version("1.5");
    let pages_id = pdf.new_object_id();
    let image_id = pdf.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => Object::Integer(4),
            "Height" => Object::Integer(4),
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => Object::Integer(8),
            "Filter" => Object::Name(b"DCTDecode".to_vec()),
        },
        raw_bytes.to_vec(),
    ));
    let content_id = pdf.add_object(Stream::new(
        Dictionary::new(),
        b"q 100 0 0 100 0 0 cm /Im1 Do Q".to_vec(),
    ));
    let page_id = pdf.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => Object::Reference(pages_id),
        "MediaBox" => vec![
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(300),
            Object::Integer(300),
        ],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Im1" => Object::Reference(image_id) },
        },
        "Contents" => Object::Reference(content_id),
    });
    pdf.objects.insert(
        pages_id,
        dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(1),
            "Kids" => vec![Object::Reference(page_id)],
        }
        .into(),
    );
    let root_id = pdf.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(pages_id),
    });
    pdf.trailer.set("Root", root_id);
    let mut target = std::io::Cursor::new(Vec::new());
    pdf.save_to(&mut target)
        .map_err(|e| format!("scanned fixture save: {e}"))?;
    Ok(target.into_inner())
}

/// Renders a blank 8x8 grayscale PNG with the crate's own png encoder — a
/// real, decodable image whose only honest OCR outcome is "no printed text".
#[cfg(test)]
pub(crate) fn render_blank_png() -> Result<Vec<u8>, String> {
    let mut bytes: Vec<u8> = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, 8, 8);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("blank png header: {e}"))?;
        writer
            .write_image_data(&[255u8; 8 * 8])
            .map_err(|e| format!("blank png pixels: {e}"))?;
    }
    Ok(bytes)
}

/// Renders `lines` into a minimal, valid OOXML package (DOCX). One `<w:p>`
/// paragraph per line, text in `<w:t xml:space=\"preserve\">` — exactly the
/// member `extract_docx_text` collects. Runs join without invented spaces;
/// tabs and breaks are explicit Word elements.
pub(crate) fn render_docx_bytes(lines: &[String]) -> Result<Vec<u8>, String> {
    use std::io::Write as _;

    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(&mut cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("[Content_Types].xml", options)
        .map_err(|error| format!("cannot start [Content_Types].xml: {error}"))?;
    zip.write_all(CONTENT_TYPES_XML.as_bytes())
        .map_err(|error| format!("cannot write [Content_Types].xml: {error}"))?;

    zip.start_file("_rels/.rels", options)
        .map_err(|error| format!("cannot start _rels/.rels: {error}"))?;
    zip.write_all(RELS_XML.as_bytes())
        .map_err(|error| format!("cannot write _rels/.rels: {error}"))?;

    let mut document = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\
         <w:body>",
    );
    write_docx_paragraphs(&mut document, lines)?;
    document.push_str("</w:body></w:document>");

    zip.start_file("word/document.xml", options)
        .map_err(|error| format!("cannot start word/document.xml: {error}"))?;
    zip.write_all(document.as_bytes())
        .map_err(|error| format!("cannot write word/document.xml: {error}"))?;
    zip.finish()
        .map_err(|error| format!("cannot finish the DOCX archive: {error}"))?;

    let bytes = cursor.into_inner();
    let reopened = crate::documents::read_docx_archive(std::io::Cursor::new(bytes.as_slice()))?;
    verify_docx_paragraphs(lines, &reopened)?;
    Ok(bytes)
}

/// Compare the actual serialized body, including blank paragraphs, order and
/// multiplicity, before publishing any bytes. This is not on-disk attestation.
fn verify_docx_paragraphs(lines: &[String], mut reopened: &str) -> Result<(), String> {
    for (index, line) in lines.iter().enumerate() {
        let expected = line.replace("\r\n", "\n").replace('\r', "\n");
        reopened = reopened
            .strip_prefix(expected.as_str())
            .and_then(|rest| rest.strip_prefix('\n'))
            .ok_or_else(|| format!("DOCX readback mismatch at paragraph {}", index + 1))?;
    }
    if !reopened.is_empty() {
        return Err("DOCX readback has unexpected trailing content".into());
    }
    Ok(())
}

/// The OOXML package's content types: one override for the main document.
const CONTENT_TYPES_XML: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\
</Types>";

/// The package root relationships: the main document part.
const RELS_XML: &str = "\
<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\
</Relationships>";

/// Emit explicit controls rather than whitespace Word can collapse.
fn write_docx_paragraphs(document: &mut String, lines: &[String]) -> Result<(), String> {
    for line in lines {
        document.push_str("<w:p><w:r>");
        let normalized = line.replace("\r\n", "\n");
        for part in normalized.split_inclusive(['\n', '\r', '\t']) {
            let value = part.trim_end_matches(['\n', '\r', '\t']);
            if !value.is_empty() {
                document.push_str("<w:t xml:space=\"preserve\">");
                document.push_str(&escape_xml_text(value)?);
                document.push_str("</w:t>");
            }
            if part.ends_with('\t') {
                document.push_str("<w:tab/>");
            } else if part.ends_with(['\n', '\r']) {
                document.push_str("<w:br/>");
            }
        }
        document.push_str("</w:r></w:p>");
    }
    Ok(())
}

/// Reject characters forbidden even as XML 1.0 references.
fn escape_xml_text(text: &str) -> Result<String, String> {
    for ch in text.chars() {
        if matches!(ch, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\u{fffe}' | '\u{ffff}')
        {
            return Err(format!(
                "DOCX cannot represent U+{:04X} in XML 1.0. Remove this character or use TXT.",
                ch as u32
            ));
        }
    }
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::documents::{extract_docx_text, extract_pdf_text};
    use std::path::PathBuf;

    /// Writes bytes to a temp file and returns its path — the real readers
    /// are file-based, so the round trip goes through the real entry points.
    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "unoone-doc-writer-{}-{name}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, bytes).expect("seed temp document");
        path
    }

    fn sample_lines() -> Vec<String> {
        [
            "UnoOne Field Report",
            "",
            "The agent wrote this document itself, through the audited",
            "file fence, as a real binary file — no cloud, no Python.",
            "Second page line one: the page break works.",
            "",
            "Line after an empty line still lands.",
        ]
        .iter()
        .map(|line| line.to_string())
        .collect()
    }

    #[test]
    fn w07_binary_order_requires_complete_nonempty_body_and_single_pdf_title() {
        let body = "First -12.34\nSecond +10.00";
        assert!(ordered_binary_text(
            "pdf",
            "Title",
            body,
            "Title First -12.34 Second +10.00"
        ));
        assert!(!ordered_binary_text(
            "pdf",
            "Title",
            body,
            "Title First -12.34 Title Second +10.00"
        ));
        assert!(!ordered_binary_text(
            "docx",
            "Title",
            body,
            "Second +10.00 First -12.34"
        ));
        assert!(!ordered_binary_text("pdf", "Title", " ", "Title"));
    }

    #[test]
    fn pdf_round_trips_through_the_real_reader() {
        let bytes = render_pdf_bytes("Field Report", &sample_lines()).expect("render pdf");
        let path = temp_file("roundtrip.pdf", &bytes);
        let extracted = extract_pdf_text(&path).expect("extract_pdf_text must read our PDF");
        for line in sample_lines() {
            if !line.trim().is_empty() {
                assert!(
                    extracted.contains(line.trim()),
                    "round trip lost {line:?} — extracted: {extracted:?}"
                );
            }
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn docx_round_trips_through_the_real_reader() {
        let bytes = render_docx_bytes(&sample_lines()).expect("render docx");
        let path = temp_file("roundtrip.docx", &bytes);
        let extracted = extract_docx_text(&path).expect("extract_docx_text must read our DOCX");
        // The reader preserves paragraph breaks: compare against
        // the same whitespace-normalized form.
        let expected = sample_lines()
            .iter()
            .map(|line| line.trim())
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let normalized = extracted.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(normalized, expected);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn pdf_text_with_parens_and_backslashes_survives_the_real_reader() {
        // Literal escaping must preserve text without injecting PDF operators.
        let nasty = vec![
            "Parens (balanced) and \\backslash survive.".to_owned(),
            "Adversarial tail: ) Tj ( injected mid-line.".to_owned(),
        ];
        let bytes = render_pdf_bytes("Nasty", &nasty).expect("render pdf");
        let path = temp_file("nasty.pdf", &bytes);
        let extracted = extract_pdf_text(&path).expect("extract");
        assert!(
            extracted.contains("Parens (balanced) and \\backslash survive."),
            "paren text corrupted: {extracted:?}"
        );
        assert!(
            extracted.contains("Adversarial tail: ) Tj ( injected mid-line."),
            "adversarial text corrupted: {extracted:?}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn pdf_rejects_unsupported_unicode_without_silent_text_loss() {
        assert!(render_pdf_bytes("नमस्ते", &[])
            .unwrap_err()
            .contains("Use DOCX or TXT"));
    }

    #[test]
    fn docx_rejects_invalid_xml_even_in_a_later_paragraph() {
        let error = render_docx_bytes(&["first".into(), "page\x0cbreak".into()]).unwrap_err();
        assert!(error.contains("U+000C"), "{error}");
    }

    #[test]
    fn docx_text_respects_xml_character_boundaries() {
        for code in (0..=31).chain([0xfffe, 0xffff]) {
            let ch = char::from_u32(code).unwrap();
            let result = escape_xml_text(&format!("a{ch}b"));
            assert_eq!(result.is_ok(), matches!(code, 9 | 10 | 13), "U+{code:04X}");
        }
        let text = " \t\n\rहिंदी 📄\u{d7ff}\u{e000}\u{fffd}\u{10ffff}";
        assert_eq!(escape_xml_text(text).unwrap(), text);
        assert_eq!(escape_xml_text("<&>").unwrap(), "&lt;&amp;&gt;");
    }

    #[test]
    fn docx_escapes_xml_so_entities_unescape_back() {
        let nasty = vec!["Amp & lt < gt > together: <not-a-tag> &amp;".to_owned()];
        let bytes = render_docx_bytes(&nasty).expect("render docx");
        let path = temp_file("nasty.docx", &bytes);
        let extracted = extract_docx_text(&path).expect("extract");
        assert!(
            extracted.contains("Amp & lt < gt > together: <not-a-tag> &amp;"),
            "XML text corrupted: {extracted:?}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn empty_pdf_and_docx_still_open() {
        // No body lines at all: the renderers must still produce files the
        // readers can load; the PDF carries a readable title even without a body.
        let pdf = render_pdf_bytes("UnoOne Field Report", &[]).expect("empty render");
        let path = temp_file("empty.pdf", &pdf);
        assert!(extract_pdf_text(&path).is_ok(), "empty-body PDF must load");
        assert!(
            extract_pdf_text(&path)
                .expect("extract")
                .contains("UnoOne Field Report"),
            "empty-body PDF carries its title"
        );
        std::fs::remove_file(&path).ok();

        let docx = render_docx_bytes(&[]).expect("empty render");
        assert!(!docx.is_empty());
    }
}

#[cfg(test)]
mod document_layout_tests {
    use super::*;

    #[test]
    fn docx_preflight_rejects_missing_duplicate_reordered_and_altered_text() {
        let lines = vec!["A".into(), "".into(), "-12.34".into(), "B\r\nC".into()];
        assert!(verify_docx_paragraphs(&lines, "A\n\n-12.34\nB\nC\n").is_ok());
        for bad in [
            "A\n-12.34\nB\nC\n",
            "A\n\n-12.34\nB\nC\nA\n",
            "A\n\n-12.34\nC\nB\n",
            "A\n\n12.34\nB\nC\n",
        ] {
            assert!(verify_docx_paragraphs(&lines, bad).is_err());
        }
    }

    #[test]
    fn wrapping_preserves_every_token_and_refuses_unprintable_words() {
        let lines = vec!["WIDE record 02 -12.34 café ".repeat(1000)];
        let wrapped = layout_lines(&lines).unwrap();
        assert!(wrapped.len() > LINES_PER_PAGE);
        assert!(wrapped
            .iter()
            .all(|line| line_width(line, BODY_SIZE) <= PAGE_WIDTH - MARGIN * 2));
        assert!(wrapped
            .iter()
            .flat_map(|s| s.split_whitespace())
            .eq(lines[0].split_whitespace()));
        assert!(layout_lines(&["W".repeat(100)]).is_err());
        assert!(layout_lines(&vec![String::new(); LINES_PER_PAGE * 100 + 1]).is_err());
    }

    #[test]
    fn long_pdf_titles_wrap_and_remain_extractable() {
        let title = "A deliberately long annual report title that would otherwise exceed the printable page width and fail";
        let bytes = render_pdf_bytes(title, &["Body text".into()]).expect("long title renders");
        let path = std::env::temp_dir().join(format!("rc09-long-title-{}.pdf", std::process::id()));
        std::fs::write(&path, &bytes).unwrap();
        let extracted = crate::documents::extract_pdf_text(&path).expect("extract long title");
        let extracted_words: Vec<&str> = extracted.split_whitespace().collect(); let title_words: Vec<&str> = title.split_whitespace().collect(); assert!(extracted_words.windows(title_words.len()).any(|window| window == title_words.as_slice())); assert!(extracted.contains("Body text"));
        std::fs::remove_file(&path).ok();
    }
}

/// Binary workflow preflight: the extracted sequence must have no extra
/// prefix/suffix, missing tokens, duplicate pages or reordered paragraphs.
pub(crate) fn ordered_binary_text(kind: &str, title: &str, content: &str, text: &str) -> bool {
    let prefix = match kind {
        "docx" => "",
        "pdf" => title,
        _ => return false,
    };
    !content.trim().is_empty()
        && text
            .split_whitespace()
            .eq(prefix.split_whitespace().chain(content.split_whitespace()))
}
